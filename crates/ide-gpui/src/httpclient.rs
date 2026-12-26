//! HTTP Client (`features/http-client`): a play icon on each request of an `.http` file sends it; the response
//! opens in an editor tab with its status, headers and body. The environment (`http-client.env.json`) chosen in
//! the tab or with Select HTTP Environment fills the `{{variables}}`; the history keeps every exchange that ran no
//! script. The play icon of a `run` line sends the requests it names, one after the other. What the tab shows can
//! be copied, an HTML response opened in the browser, and the cookies kept between requests listed and deleted.

use crate::backend::Backend;
use crate::prompt::Level;
use crate::syntax::LineStyles;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::error::ErrorKind;
use ide_core::{IdeResult, RequestId};
use ide_host::ops;
use ide_http::{HttpEnvironmentSource, HttpExchange};
use std::collections::HashMap;
use std::path::PathBuf;

actions!(http_client, [SelectHttpEnvironment, ShowHttpHistory, ShowHttpCookies, ConvertToCurl]);

pub const TAB_KEY: &str = "http-response";

/// The request a response tab shows, so Run Again can send it again.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub path: PathBuf,
    pub text: String,
    pub index: u32,
}

/// Larger bodies are shown without colours.
const MAX_COLOURED: usize = 200_000;

/// What the window keeps for the HTTP client.
#[derive(Default)]
pub struct State {
    /// The environment of the requests (`None`: no environment).
    env: Option<String>,
    /// The folder whose environment files a request file uses, where it is not the closest one.
    env_dirs: HashMap<PathBuf, PathBuf>,
    /// The response tab whose events this window follows.
    subscribed: Option<EntityId>,
    /// Run Again / Environment asked for by the response tab, handled on the next render with a window.
    pub(crate) pending: Option<Source>,
    choose_pending: bool,
    cookies_pending: bool,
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
    /// Stop the request on its way.
    Stop(RequestId),
    /// List the cookies kept between requests.
    ShowCookies,
    /// Copy what the pane shows; whether the body was cut short.
    Copy(String, bool),
    /// Show the HTML page in the browser.
    OpenInBrowser(String),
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

/// The headers as they came: a `Name: value` on each line.
pub fn headers_text(exchange: &HttpExchange) -> String {
    let headers = exchange.response.iter().flat_map(|r| &r.headers);
    headers.map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("\n")
}

/// The page of an HTML response.
pub fn html_page(exchange: &HttpExchange) -> Option<String> {
    let response = exchange.response.as_ref()?;
    let html = response.content_type.as_deref().and_then(body_language) == Some("html");
    response.body.clone().filter(|body| html && !body.is_empty())
}

/// The grammar a body of `content_type` is coloured with.
pub fn body_language(content_type: &str) -> Option<&'static str> {
    let media = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    match media.as_str() {
        "text/html" | "application/xhtml+xml" => Some("html"),
        m if m.ends_with("/json") || m.ends_with("+json") => Some("json"),
        m if m.ends_with("/xml") || m.ends_with("+xml") => Some("xml"),
        _ => None,
    }
}

/// What the scripts of the request printed: pre-request logs, then the tests, logs and error of the handlers.
/// `true` marks a failure.
pub fn script_lines(exchange: &HttpExchange) -> Vec<(bool, String)> {
    let mut lines: Vec<(bool, String)> =
        exchange.pre_script.iter().flat_map(|s| &s.logs).map(|l| (false, l.clone())).collect();
    if let Some(script) = &exchange.script {
        lines.extend(script.tests.iter().map(|t| match (&t.message, t.passed) {
            (_, true) => (false, format!("PASS  {}", t.name)),
            (Some(m), false) => (true, format!("FAIL  {} \u{b7} {m}", t.name)),
            (None, false) => (true, format!("FAIL  {}", t.name)),
        }));
        lines.extend(script.logs.iter().map(|l| (false, l.clone())));
        lines.extend(script.error.iter().map(|e| (true, format!("Error \u{b7} {e}"))));
    }
    lines
}

/// The body of an exchange as lines with their colours, kept until another one is shown.
struct Body {
    exchange: String,
    lines: Vec<String>,
    styles: Vec<LineStyles>,
}

pub struct ResponseView {
    pub source: Option<Source>,
    /// The exchange shown.
    pub exchange: Option<HttpExchange>,
    /// Every exchange of a `run`, in the order sent; empty for a single request.
    pub steps: Vec<HttpExchange>,
    /// The request on its way, for Stop.
    pub request: Option<RequestId>,
    body: Option<Body>,
    pub error: Option<String>,
    pub running: bool,
    pub env: Option<String>,
    pub pane: Pane,
    pub sends: u64,
}

impl ResponseView {
    pub fn new() -> Self {
        Self {
            source: None,
            exchange: None,
            steps: Vec::new(),
            request: None,
            body: None,
            error: None,
            running: false,
            env: None,
            pane: Pane::Body,
            sends: 0,
        }
    }

    /// Shows what came back: the last exchange, and the list of them when a `run` sent several.
    fn show(&mut self, result: IdeResult<Sent>) {
        (self.running, self.request) = (false, None);
        (self.exchange, self.error, self.steps) = match result {
            Ok(mut sent) => {
                let steps = if sent.exchanges.len() > 1 { sent.exchanges.clone() } else { Vec::new() };
                (sent.exchanges.pop(), sent.error, steps)
            }
            Err(e) if e.kind == ErrorKind::Cancelled => (None, Some("The request was stopped".into()), Vec::new()),
            Err(e) => (None, Some(e.message), Vec::new()),
        };
    }

    /// The lines of the shown body and their colours.
    pub fn body(&mut self, cx: &App) -> (&[String], &[LineStyles]) {
        let id = self.exchange.as_ref().map(|e| e.entry.id.clone()).unwrap_or_default();
        if self.body.as_ref().is_none_or(|b| b.exchange != id) {
            let text = self.exchange.as_ref().map(body_text).unwrap_or_default();
            let lines: Vec<String> = text.lines().map(str::to_owned).collect();
            let language = self
                .exchange
                .as_ref()
                .and_then(|e| e.response.as_ref()?.content_type.as_deref())
                .and_then(body_language)
                .filter(|_| text.len() <= MAX_COLOURED);
            let styles = language.map(|l| crate::syntax::line_styles(l, &lines, cx)).unwrap_or_default();
            self.body = Some(Body { exchange: id, lines, styles });
        }
        let body = self.body.as_ref().expect("made above");
        (&body.lines, &body.styles)
    }

    /// Copy in the toolbar: what the pane shows; none when there is nothing to copy.
    pub fn shown_text(&self) -> Option<String> {
        let exchange = self.exchange.as_ref()?;
        let response = exchange.response.as_ref()?;
        let text = match self.pane {
            Pane::Body => response.body.as_ref().map(|_| body_text(exchange))?,
            Pane::Headers => headers_text(exchange),
        };
        Some(text).filter(|text| !text.is_empty())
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

/// An icon button of the response's toolbar.
fn tool(id: &'static str, icon: &'static str, tip: &'static str, cx: &App) -> Button {
    Button::new(id)
        .debug_selector(move || id.into())
        .small()
        .ghost()
        .child(crate::icons::icon(icon, metrics::ICON, cx))
        .tooltip(crate::locale::text(tip))
}

impl Render for ResponseView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let env = self.env.clone().unwrap_or_else(|| "No Environment".into());
        let run = match self.request.filter(|_| self.running) {
            Some(request) => Button::new("http-stop")
                .debug_selector(|| "http-stop".into())
                .small()
                .label(crate::locale::text("Stop"))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(ResponseEvent::Stop(request)))),
            None => Button::new("http-rerun")
                .debug_selector(|| "http-rerun".into())
                .small()
                .label(crate::locale::text("Run Again"))
                .disabled(self.source.is_none())
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ResponseEvent::Rerun))),
        };
        let page = self.exchange.as_ref().and_then(html_page);
        let copied = self.shown_text();
        let truncated = self.pane == Pane::Body
            && self.exchange.as_ref().and_then(|e| e.response.as_ref()).is_some_and(|r| r.truncated);
        let copy = if self.pane == Pane::Body { "Copy Response Body" } else { "Copy Response Headers" };
        let view = div()
            .ml_auto()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .children(page.map(|page| {
                tool("http-open-page", "toolwindow-remote-host", "Open in Browser", cx)
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(ResponseEvent::OpenInBrowser(page.clone()))))
            }))
            .child(tool("http-copy", "copy", copy, cx).disabled(copied.is_none()).on_click(cx.listener(
                move |_, _, _, cx| {
                    if let Some(text) = &copied {
                        cx.emit(ResponseEvent::Copy(text.clone(), truncated));
                    }
                },
            )))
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
        let toolbar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .child(run)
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
            .child(
                Button::new("http-cookies")
                    .debug_selector(|| "http-cookies".into())
                    .small()
                    .ghost()
                    .label(crate::locale::text("Cookies"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ResponseEvent::ShowCookies))),
            )
            .child(view);
        let shown = self.exchange.as_ref().map(|e| e.entry.id.clone());
        let steps: Vec<AnyElement> =
            self.steps
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    let failed =
                        e.response.as_ref().is_none_or(|r| r.status >= 400) || script_lines(e).iter().any(|l| l.0);
                    div()
                        .id(("http-step", i))
                        .debug_selector(move || format!("http-step-{i}"))
                        .h(px(24.))
                        .px_2()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .rounded(metrics::control_radius())
                        .when(shown.as_ref() == Some(&e.entry.id), |d| d.bg(p.selected))
                        .hover(|d| d.bg(p.hover))
                        .child(div().flex_1().min_w_0().truncate().child(
                            e.entry.name.clone().unwrap_or_else(|| format!("{} {}", e.entry.method, e.entry.url)),
                        ))
                        .child(div().text_color(if failed { p.danger } else { p.success }).child(status_line(e)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.exchange = this.steps.get(i).cloned();
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect();
        let error = self.error.clone();
        let pane = self.pane;
        let body: Vec<AnyElement> = if pane == Pane::Body && self.exchange.is_some() {
            let (lines, styles) = self.body(cx);
            lines
                .iter()
                .enumerate()
                .map(|(i, l)| match styles.get(i) {
                    Some(own) => div().child(StyledText::new(l.clone()).with_highlights(own.clone())),
                    None => div().child(l.clone()),
                })
                .map(IntoElement::into_any_element)
                .collect()
        } else {
            Vec::new()
        };
        let content: AnyElement = match (&self.exchange, &self.error) {
            (None, Some(_)) => div().into_any_element(),
            (None, None) => div()
                .p_3()
                .text_color(p.fg_muted)
                .child(if self.running { "Sending the request\u{2026}" } else { "No response yet" })
                .into_any_element(),
            (Some(exchange), _) => {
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
                let pane: AnyElement = match pane {
                    Pane::Body => div()
                        .debug_selector(|| "http-body".into())
                        .font_family(theme::CODE_FONT)
                        .text_size(metrics::fs_ui())
                        .whitespace_normal()
                        .children(body)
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
                    .when(exchange.script.is_some() || exchange.pre_script.is_some(), |d| {
                        d.child(
                            div()
                                .debug_selector(|| "http-handler-results".into())
                                .text_color(p.fg_muted)
                                .child(crate::locale::text("Session only \u{b7} excluded from history"))
                                .children(script_lines(exchange).into_iter().map(|(failed, s)| {
                                    div().text_color(if failed { p.danger } else { p.fg }).child(s)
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
            .when(!steps.is_empty(), |d| {
                d.child(
                    div()
                        .id("http-steps")
                        .debug_selector(|| "http-steps".into())
                        .max_h(px(168.))
                        .flex_none()
                        .overflow_y_scroll()
                        .p_1()
                        .border_b_1()
                        .border_color(p.border)
                        .children(steps),
                )
            })
            .when_some(error, |d, e| {
                d.child(div().debug_selector(|| "http-error".into()).p_3().text_color(p.danger).child(e))
            })
            .child(div().id("http-response-scroll").flex_1().min_h_0().overflow_y_scroll().child(content))
    }
}

/// What a send brought back: one exchange, or those of a `run` up to the one that could not be sent.
pub struct Sent {
    pub exchanges: Vec<HttpExchange>,
    pub error: Option<String>,
}

/// Sends request `index` of `text` with `env`, or the requests its `run` line names; `request` cancels it.
pub fn send(
    backend: &Backend,
    source: Source,
    request: RequestId,
    env: Option<String>,
    env_dir: Option<PathBuf>,
    cx: &App,
) -> Task<IdeResult<Sent>> {
    backend.call_trusted(cx, move |host, w| async move {
        let env_dir = env_dir.map(Into::into);
        let path = Some(source.path.clone().into());
        let run = ide_http::parse::requests(&source.text)?.get(source.index as usize).is_some_and(|r| r.kind == "run");
        if !run {
            let sent = ops::http::http_execute(
                &host,
                &w,
                request,
                path,
                source.text,
                source.index,
                env,
                None,
                Vec::new(),
                env_dir,
            );
            return Ok(Sent { exchanges: vec![sent.await?], error: None });
        }
        let steps = ops::http::http_run_steps(&host, &w, request, path.clone(), source.text, source.index).await?;
        let mut exchanges = Vec::new();
        for step in steps {
            let sent = ops::http::http_execute(
                &host,
                &w,
                request,
                Some(step.file),
                step.text,
                step.index,
                env.clone(),
                path.clone(),
                step.overrides,
                env_dir.clone(),
            );
            match sent.await {
                Ok(exchange) => exchanges.push(exchange),
                Err(e) if exchanges.is_empty() => return Err(e),
                Err(e) if e.kind == ErrorKind::Cancelled => {
                    return Ok(Sent { exchanges, error: Some("The run was stopped".into()) });
                }
                Err(e) => return Ok(Sent { exchanges, error: Some(e.message) }),
            }
        }
        Ok(Sent { exchanges, error: None })
    })
}

/// An environment to pick: its name, the file it comes from, and the folder to remember when that is not the closest.
#[derive(Clone, Debug, PartialEq)]
pub struct EnvChoice {
    pub env: String,
    pub file: String,
    pub dir: Option<PathBuf>,
}

pub fn env_choices(sources: &[HttpEnvironmentSource]) -> Vec<EnvChoice> {
    let choice = |n: usize, s: &HttpEnvironmentSource, env: &String| EnvChoice {
        env: env.clone(),
        file: s.label.clone(),
        dir: (n > 0).then(|| s.dir.clone().into_path_buf()),
    };
    sources.iter().enumerate().flat_map(|(n, s)| s.environments.iter().map(move |env| choice(n, s, env))).collect()
}

/// The request on `line` of `text`.
fn request_at(text: &str, line: u32) -> IdeResult<Option<u32>> {
    let found = ide_http::parse::requests(text)?
        .into_iter()
        .find(|r| r.kind != "run" && (r.start_line..=r.end_line).contains(&line));
    Ok(found.map(|r| r.index))
}

impl Workspace {
    /// Does what the response tab or a play icon asked for since the last frame.
    pub(crate) fn http_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let me = cx.entity();
        if let Some(source) = self.http.pending.take() {
            let me = me.clone();
            window.defer(cx, move |window, cx| me.update(cx, |this, cx| this.http_send(source, window, cx)));
        }
        if std::mem::take(&mut self.http.cookies_pending) {
            let backend = self.backend().clone();
            window.defer(cx, move |window, cx| {
                crate::httpcookies::open(backend, window, cx);
            });
        }
        if std::mem::take(&mut self.http.choose_pending) {
            window.defer(cx, move |window, cx| me.update(cx, |this, cx| this.http_choose_environment(window, cx)));
        }
    }

    /// The response tab of the HTTP client, opened (and brought to the front) on first use.
    fn http_view(&mut self, cx: &mut Context<Self>) -> Entity<ResponseView> {
        let env = self.http.env.clone();
        let make = |cx: &mut Context<crate::editor::EditorArea>| {
            cx.new(|_| {
                let mut v = ResponseView::new();
                v.env = env;
                v
            })
            .into()
        };
        let view = self.editors().clone().update(cx, |a, cx| a.open_extra(TAB_KEY, "Response", "file-http", make, cx));
        let view: Entity<ResponseView> = view.downcast().expect("the response view");
        if self.http.subscribed.as_ref() != Some(&view.entity_id()) {
            self.http.subscribed = Some(view.entity_id());
            cx.subscribe(&view, |this, view, event: &ResponseEvent, cx| match event {
                ResponseEvent::ClearGlobals => {
                    this.backend()
                        .call_trusted(cx, |host, w| async move {
                            host.project(&w)?.http_globals.lock().clear();
                            Ok(())
                        })
                        .detach();
                }
                ResponseEvent::Rerun => {
                    if let Some(source) = view.read(cx).source.clone() {
                        this.http.pending = Some(source);
                        cx.notify();
                    }
                }
                ResponseEvent::ChooseEnvironment => {
                    this.http.choose_pending = true;
                    cx.notify();
                }
                ResponseEvent::Stop(request) => this.backend().host.cancel_request(*request),
                ResponseEvent::ShowCookies => {
                    this.http.cookies_pending = true;
                    cx.notify();
                }
                ResponseEvent::Copy(text, truncated) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    if *truncated {
                        this.notify(Level::Info, crate::locale::text("Copied the response body (truncated)"), cx);
                    }
                }
                ResponseEvent::OpenInBrowser(page) => this.http_open_page(page.clone(), cx),
            })
            .detach();
        }
        view
    }

    /// Serves an HTML response from the built-in web server of this machine and opens it in the browser.
    fn http_open_page(&mut self, page: String, cx: &mut Context<Self>) {
        let url = self.backend().call(cx, |host, _| async move { host.web.html_url(page).await });
        cx.spawn(async move |this, cx| {
            let url = url.await;
            this.update(cx, |this, cx| match url {
                Ok(url) => cx.open_url(&url),
                Err(e) => this.notify(Level::Error, e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Sends a request of an `.http` file with the chosen environment and shows the response.
    pub fn http_send(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.http_view(cx);
        let env = self.http.env.clone();
        let env_dir = self.http.env_dirs.get(&source.path).cloned();
        let request = RequestId::next();
        let previous = view.update(cx, |v, cx| {
            (v.source, v.running, v.error, v.env) = (Some(source.clone()), true, None, env.clone());
            v.steps.clear();
            v.sends += 1;
            cx.notify();
            v.request.replace(request)
        });
        // Its answer would be ignored: a newer request replaces it.
        if let Some(previous) = previous {
            self.backend().host.cancel_request(previous);
        }
        let sent = view.read(cx).sends;
        let task = send(self.backend(), source, request, env, env_dir, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let title = view.update(cx, |v, cx| {
                if v.sends != sent {
                    return None;
                }
                v.show(result);
                cx.notify();
                Some(v.title())
            });
            let Some(title) = title else { return };
            this.update(cx, |this, cx| {
                this.editors().clone().update(cx, |a, cx| a.set_extra_title(TAB_KEY, title, cx))
            })
            .ok();
        })
        .detach();
    }

    /// The request file the HTTP client's actions are about: the one in front, else the one of the response tab.
    fn http_file(&self, cx: &App) -> Option<PathBuf> {
        let editors = self.editors().read(cx);
        editors
            .active()
            .map(|v| v.read(cx).path.clone())
            .filter(|p| p.extension().is_some_and(|e| e == "http" || e == "rest"))
            .or_else(|| {
                let view = editors.extra(TAB_KEY)?.downcast::<ResponseView>().ok()?;
                view.read(cx).source.as_ref().map(|s| s.path.clone())
            })
    }

    /// Select HTTP Environment: the environments of the request file in front (or of the project), those of the
    /// closest environment file first. Picking one of another file uses that file for this request file.
    pub fn http_choose_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.http_file(cx);
        let ask = path.clone();
        let task = self.backend().call_trusted(cx, move |host, w| async move {
            ops::http::http_environment_sources(&host, &w, ask.map(Into::into)).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let sources = match task.await {
                Ok(sources) => sources,
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.notify(Level::Error, format!("HTTP environments: {}", e.message), cx)
                    })
                    .ok();
                    return;
                }
            };
            this.update_in(cx, |this, window, cx| {
                for (s, e) in sources.iter().filter_map(|s| Some((s, s.error.as_ref()?))) {
                    this.notify(Level::Warning, format!("{}: {e}", s.label), cx);
                }
                let choices = env_choices(&sources);
                let mut items = vec![crate::chooser::Item::new("No Environment")];
                items.extend(choices.iter().map(|c| crate::chooser::Item::new(c.env.clone()).detail(c.file.clone())));
                let me = cx.weak_entity();
                this.chooser().clone().update(cx, |c, cx| {
                    c.show(
                        "HTTP Environment",
                        "Environment",
                        items,
                        false,
                        move |picked, _, cx| {
                            let crate::chooser::Picked::Item(i) = picked else { return };
                            let choice = i.checked_sub(1).and_then(|i| choices.get(i).cloned());
                            me.update(cx, |this, cx| {
                                if let Some(path) = &path {
                                    match choice.as_ref().and_then(|c| c.dir.clone()) {
                                        Some(dir) => this.http.env_dirs.insert(path.clone(), dir),
                                        None => this.http.env_dirs.remove(path),
                                    };
                                }
                                this.set_http_env(choice.map(|c| c.env), cx)
                            })
                            .ok();
                        },
                        window,
                        cx,
                    )
                });
            })
            .ok();
        })
        .detach();
    }

    pub fn set_http_env(&mut self, env: Option<String>, cx: &mut Context<Self>) {
        if self.http.env == env {
            return;
        }
        self.http.env = env.clone();
        if let Some(plugins) = self.backend().plugins() {
            plugins.set_http_environment(&self.backend().window, env.as_deref());
        }
        let path = self.http_file(cx).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let change = ide_plugin::HttpEnvironmentChangedEvent { path, environment: env.clone() };
        self.post_plugin_event(ide_plugin::WorkbenchEvent::HttpEnvironmentChanged(change), cx);
        if let Some(view) = self.editors().read(cx).extra(TAB_KEY)
            && let Ok(view) = view.downcast::<ResponseView>()
        {
            view.update(cx, |v, cx| {
                v.env = env;
                cx.notify();
            });
        }
        cx.notify();
    }

    pub fn http_env(&self) -> Option<&str> {
        self.http.env.as_deref()
    }

    /// Convert to cURL and Copy: the request at the caret, with its variables filled in.
    pub fn http_copy_curl(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.editors().read(cx).active() else { return };
        let (path, text, line) = {
            let v = view.read(cx);
            (v.path.clone(), v.text(cx), v.cursor(cx).line)
        };
        let index = match request_at(&text, line) {
            Ok(Some(index)) => index,
            Ok(None) => return self.notify(Level::Info, crate::locale::text("No HTTP request at the caret"), cx),
            Err(e) => return self.notify(Level::Error, e.message, cx),
        };
        let env = self.http.env.clone();
        let env_dir = self.http.env_dirs.get(&path).cloned().map(Into::into);
        let task = self.backend().call_trusted(cx, move |host, w| async move {
            ops::http::http_curl(&host, &w, Some(path.into()), text, index, env, env_dir).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(command) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(command));
                    this.notify(Level::Info, crate::locale::text("The cURL command is in the clipboard"), cx);
                }
                Err(e) => this.notify(Level::Error, e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Show HTTP Requests History: a past exchange opens in the response tab.
    pub fn http_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.backend().call_trusted(cx, |host, w| async move { ops::http::http_history(&host, &w).await });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(entries) = task.await else { return };
            this.update_in(cx, |this, window, cx| {
                let items = entries
                    .iter()
                    .map(|e| {
                        let status = e.status.map(|s| s.to_string()).or_else(|| e.error.clone()).unwrap_or_default();
                        crate::chooser::Item::new(format!("{} {}", e.method, e.url)).detail(status)
                    })
                    .collect();
                let ids: Vec<String> = entries.iter().map(|e| e.id.clone()).collect();
                let me = cx.weak_entity();
                this.chooser().clone().update(cx, |c, cx| {
                    c.show(
                        "HTTP Requests History",
                        "Request",
                        items,
                        false,
                        move |picked, window, cx| {
                            if let crate::chooser::Picked::Item(i) = picked {
                                let id = ids[i].clone();
                                me.update(cx, |this, cx| this.http_show_history(id, window, cx)).ok();
                            }
                        },
                        window,
                        cx,
                    )
                });
            })
            .ok();
        })
        .detach();
    }

    fn http_show_history(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.http_view(cx);
        let fetch = view.update(cx, |v, _| {
            v.sends += 1;
            v.sends
        });
        let task = self
            .backend()
            .call_trusted(cx, move |host, w| async move { ops::http::http_history_get(&host, &w, id).await });
        cx.spawn_in(window, async move |_, cx| {
            let result = task.await;
            view.update(cx, |v, cx| {
                if v.sends != fetch {
                    return;
                }
                match result {
                    Ok(exchange) => (v.exchange, v.source, v.error) = (Some(exchange), None, None),
                    Err(e) => v.error = Some(e.message),
                }
                v.steps.clear();
                (v.running, v.request) = (false, None);
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_http::{HistoryEntry, HttpResponse, PreparedRequest};

    fn exchange(body: &str, content_type: &str) -> HttpExchange {
        HttpExchange {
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
            script: None,
            pre_script: None,
        }
    }

    #[test]
    fn script_results_list_logs_then_tests_and_mark_failures() {
        let mut e = exchange("", "text/plain");
        e.pre_script = Some(ide_http::HttpPreScriptResult { logs: vec!["signed".into()] });
        let test = |name: &str, passed, message: Option<&str>| ide_http::HttpScriptTest {
            name: name.into(),
            passed,
            message: message.map(Into::into),
        };
        e.script = Some(ide_http::HttpScriptResult {
            tests: vec![test("ok", true, None), test("bad", false, Some("oops"))],
            logs: vec!["done".into()],
            error: None,
        });
        let lines = script_lines(&e);
        assert_eq!(
            lines,
            [
                (false, "signed".to_owned()),
                (false, "PASS  ok".into()),
                (true, "FAIL  bad \u{b7} oops".into()),
                (false, "done".into())
            ]
        );
    }

    #[test]
    fn copy_takes_what_the_pane_shows() {
        let mut view = ResponseView::new();
        assert_eq!(view.shown_text(), None);
        view.exchange = Some(exchange("{\"a\":1}", "application/json"));
        assert_eq!(view.shown_text().as_deref(), Some("{\n  \"a\": 1\n}"));
        view.pane = Pane::Headers;
        view.exchange.as_mut().unwrap().response.as_mut().unwrap().headers.push(("X-A".into(), "b: c".into()));
        assert_eq!(view.shown_text().as_deref(), Some("content-type: application/json\nX-A: b: c"));
        view.pane = Pane::Body;
        view.exchange = Some(exchange("", "text/plain"));
        assert_eq!(view.shown_text(), None);
        // "(binary body)" is no body.
        view.exchange.as_mut().unwrap().response.as_mut().unwrap().body = None;
        assert_eq!(view.shown_text(), None);
    }

    #[test]
    fn only_html_responses_are_pages() {
        assert_eq!(html_page(&exchange("<p>1</p>", "text/html; charset=utf-8")).as_deref(), Some("<p>1</p>"));
        assert_eq!(html_page(&exchange("{}", "application/json")), None);
        assert_eq!(html_page(&exchange("", "text/html")), None);
    }

    #[test]
    fn json_xml_and_html_bodies_are_coloured() {
        assert_eq!(body_language("application/problem+json; charset=utf-8"), Some("json"));
        assert_eq!(body_language("text/html;charset=utf-8"), Some("html"));
        assert_eq!(body_language("application/soap+xml"), Some("xml"));
        assert_eq!(body_language("text/plain"), None);
    }

    #[test]
    fn only_an_environment_of_a_farther_file_remembers_its_folder() {
        let source = |dir: &str, envs: &[&str]| HttpEnvironmentSource {
            dir: PathBuf::from(dir).into(),
            label: format!("{dir}/http-client.env.json"),
            environments: envs.iter().map(|e| (*e).to_owned()).collect(),
            error: None,
        };
        let found = env_choices(&[source("a/b", &["dev", "prod"]), source("a", &["dev"])]);
        let got: Vec<_> = found.iter().map(|c| (c.env.as_str(), c.dir.is_some())).collect();
        assert_eq!(got, [("dev", false), ("prod", false), ("dev", true)]);
    }

    #[test]
    fn the_caret_picks_the_request_around_it() {
        let text = "### a\nGET http://x/a\nAccept: */*\n\n### b\nPOST http://x/b\n\n{}\n";
        assert_eq!(request_at(text, 2).unwrap(), Some(0));
        assert_eq!(request_at(text, 7).unwrap(), Some(1));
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
