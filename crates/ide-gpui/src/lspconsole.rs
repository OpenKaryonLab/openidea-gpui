//! The LSP Console tool window: one language server's client requests, with their time, duration and outcome.
//! Tracing is off until the user turns it on, and the trace never holds file contents (see `ide-lsp::trace`).
//! The window reads the trace again every half second while it shows and tracing is on.

use crate::backend::Backend;
use crate::icons;
use crate::locale::text;
use crate::lsp::{Intel, IntelEvent};
use crate::theme::{self, metrics};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::ServerId;
use ide_host::ops;
use ide_lsp::trace::{LspTrace, Outcome};
use ide_lsp::types::ServerInfo;
use std::time::Duration;

actions!(lspconsole, [ViewLspConsole, ToggleTrace, ClearTrace, LineUp, LineDown, PageUp, PageDown]);

const PAGE: usize = 10;

const POLL: Duration = Duration::from_millis(500);

pub struct LspConsolePanel {
    backend: Backend,
    pub servers: Vec<ServerInfo>,
    pub chosen: Option<ServerId>,
    pub trace: Option<LspTrace>,
    picker: Option<Point<Pixels>>,
    started: bool,
    /// Whether a read of the host has been applied.
    loaded: bool,
    /// Counts what is asked of the host; only the answer to the latest ask is applied.
    generation: u64,
    /// Set by each render: the poll stops when the window was not drawn since the last read.
    seen: bool,
    poll: Option<Task<()>>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// The row at the top of the list, for the keyboard.
    top: usize,
    _intel: Subscription,
}

impl LspConsolePanel {
    pub fn new(backend: Backend, intel: &Entity<Intel>, cx: &mut Context<Self>) -> Self {
        // A server that starts or goes away after the window opened.
        let subscription = cx.subscribe(intel, |this, _, event, cx| {
            if matches!(event, IntelEvent::Changed) {
                this.reload(cx);
            }
        });
        Self {
            backend,
            servers: Vec::new(),
            chosen: None,
            trace: None,
            picker: None,
            started: false,
            loaded: false,
            generation: 0,
            seen: false,
            poll: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            top: 0,
            _intel: subscription,
        }
    }

    pub fn polling(&self) -> bool {
        self.poll.is_some()
    }

    pub fn loaded(&self) -> bool {
        self.loaded
    }

    /// The first row in view: the wheel moves it as well as the keys.
    fn visible_top(&self) -> usize {
        let state = self.scroll.0.borrow();
        match state.last_item_size {
            Some(size) if size.item.height > px(0.) => {
                ((-state.base_handle.offset().y) / size.item.height).floor().max(0.) as usize
            }
            _ => self.top,
        }
    }

    /// A project was opened: nothing of the last one stays.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.servers.clear();
        self.chosen = None;
        self.trace = None;
        self.picker = None;
        self.poll = None;
        self.top = 0;
        self.loaded = false;
        self.reload(cx);
    }

    fn scroll_by(&mut self, up: bool, step: usize, cx: &mut Context<Self>) {
        let rows = self.trace.as_ref().map_or(0, |t| t.rows.len());
        self.top = self.visible_top();
        self.top = if up { self.top.saturating_sub(step) } else { (self.top + step).min(rows.saturating_sub(1)) };
        self.scroll.scroll_to_item(self.top, ScrollStrategy::Top);
        cx.notify();
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn tracing(&self) -> bool {
        self.trace.as_ref().is_some_and(|t| t.enabled)
    }

    /// Reads the servers and the chosen one's trace.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let want = self.chosen;
        self.generation += 1;
        let issued = self.generation;
        let task = self.backend.call(cx, move |host, window| async move {
            let servers = ops::lsp::lsp_servers(&host, &window)?;
            let id = want.filter(|id| servers.iter().any(|s| s.id == *id)).or(servers.first().map(|s| s.id));
            let trace = id.map(|id| ops::lsp::lsp_trace(&host, &window, id)).transpose()?;
            Ok((servers, id, trace))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                // Something was asked after this: its answer is the one that counts.
                if this.generation != issued {
                    return;
                }
                if let Ok((servers, id, trace)) = result {
                    this.servers = servers;
                    this.chosen = id;
                    this.trace = trace;
                    this.loaded = true;
                }
                this.poll_while_tracing(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn poll_while_tracing(&mut self, cx: &mut Context<Self>) {
        if self.poll.is_some() || !self.tracing() {
            return;
        }
        self.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let more = this.update(cx, |this, cx| {
                    let go = this.seen && this.tracing();
                    if go {
                        this.seen = false;
                        this.reload(cx);
                    } else {
                        this.poll = None;
                    }
                    go
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    pub fn choose(&mut self, id: ServerId, cx: &mut Context<Self>) {
        self.chosen = Some(id);
        self.trace = None;
        self.top = 0;
        self.reload(cx);
    }

    pub fn set_tracing(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let Some(id) = self.chosen else { return };
        if self.tracing() == enabled {
            return;
        }
        self.generation += 1;
        if let Some(trace) = &mut self.trace {
            trace.enabled = enabled;
        }
        let task = self
            .backend
            .call_trusted(cx, move |host, window| async move { ops::lsp::lsp_set_trace(&host, &window, id, enabled) });
        self.then_reload(task, cx);
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.chosen else { return };
        self.generation += 1;
        self.top = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        let task = self
            .backend
            .call_trusted(cx, move |host, window| async move { ops::lsp::lsp_clear_trace(&host, &window, id) });
        self.then_reload(task, cx);
    }

    fn then_reload(&mut self, task: Task<ide_core::IdeResult<()>>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            task.await.ok();
            this.update(cx, |this, cx| this.reload(cx)).ok();
        })
        .detach();
    }

    fn server_label(s: &ServerInfo) -> String {
        let name = s.label.clone().unwrap_or_else(|| s.name.clone());
        match s.root.file_name() {
            Some(folder) => format!("{name} \u{b7} {}", folder.to_string_lossy()),
            None => name,
        }
    }
}

fn clock(ms: f64) -> String {
    jiff::Timestamp::from_millisecond(ms as i64)
        .map(|t| t.to_zoned(jiff::tz::TimeZone::system()).strftime("%H:%M:%S%.3f").to_string())
        .unwrap_or_default()
}

fn duration(ms: u32) -> String {
    if ms >= 1000 { format!("{:.1} s", f64::from(ms) / 1000.) } else { format!("{ms} ms") }
}

impl Focusable for LspConsolePanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for LspConsolePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.seen = true;
        if !self.started {
            self.started = true;
            self.reload(cx);
        }
        self.poll_while_tracing(cx);
        let p = *theme::palette(cx);
        let tracing = self.tracing();
        let chosen = self.servers.iter().find(|s| Some(s.id) == self.chosen).map(Self::server_label);
        let picker = div()
            .id("lspconsole-server")
            .debug_selector(|| "lspconsole-server".to_owned())
            .h(px(24.))
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .max_w(px(280.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .tooltip(theme::tooltip(text("Language Server")))
            .child(div().min_w_0().truncate().child(chosen.unwrap_or_else(|| text("No servers").to_string())))
            .child(icons::icon("chevron-down", metrics::ICON, cx))
            .when(!self.servers.is_empty(), |d| {
                d.on_click(cx.listener(|this, _, window, cx| {
                    this.picker = Some(window.mouse_position());
                    cx.notify()
                }))
            });
        let counts = self.trace.as_ref().map(|t| t.counts).unwrap_or_default();
        let toolbar = div()
            .flex_none()
            .h(px(30.))
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .border_b_1()
            .border_color(p.border)
            .child(picker)
            .child(
                div()
                    .id("lspconsole-trace")
                    .debug_selector(|| "lspconsole-trace".to_owned())
                    .h(px(22.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .when(tracing, |d| d.bg(p.selected))
                    .hover(|d| d.bg(p.hover))
                    .tooltip(theme::tooltip(text("Record this server's requests")))
                    .child(text("Trace"))
                    .when(self.chosen.is_some(), |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            let on = !this.tracing();
                            this.set_tracing(on, cx)
                        }))
                    }),
            )
            .child(
                crate::find::icon_button("lspconsole-clear", "trash", text("Clear").to_string(), false, cx)
                    .debug_selector(|| "lspconsole-clear".to_owned())
                    .when(self.chosen.is_some(), |d| d.on_click(cx.listener(|this, _, _, cx| this.clear(cx)))),
            )
            .child(div().flex_1())
            .child(
                div()
                    .debug_selector(|| "lspconsole-counts".to_owned())
                    .flex_none()
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child(format!(
                        "{} {} \u{b7} {} {} \u{b7} {} {}",
                        counts.ok,
                        text("ok"),
                        counts.cancelled,
                        text("cancelled"),
                        counts.failed,
                        text("failed")
                    )),
            );
        let empty = |title: String, detail: String| {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .px_4()
                .child(div().text_color(p.fg).child(title))
                .child(div().text_color(p.fg_muted).text_size(metrics::fs_small()).child(detail))
                .into_any_element()
        };
        let rows = self.trace.as_ref().map(|t| t.rows.as_slice()).unwrap_or_default();
        let body = if self.servers.is_empty() {
            empty(text("No language servers").to_string(), text("Open a file to start one.").to_string())
        } else if !tracing && rows.is_empty() {
            empty(
                text("Tracing is off.").to_string(),
                text("It records method names, times and outcomes, never file contents.").to_string(),
            )
        } else if rows.is_empty() {
            empty(text("Waiting for requests\u{2026}").to_string(), String::new())
        } else {
            let this = cx.entity();
            uniform_list("lspconsole-rows", rows.len(), move |range, _, cx| {
                let p = *theme::palette(cx);
                let panel = this.read(cx);
                let rows = panel.trace.as_ref().map(|t| t.rows.as_slice()).unwrap_or_default();
                range
                    .filter_map(|i| rows.len().checked_sub(i + 1).and_then(|at| rows.get(at)))
                    .map(|r| {
                        let color = match r.outcome {
                            Outcome::Failed => p.danger,
                            Outcome::Cancelled | Outcome::Running => p.fg_muted,
                            Outcome::Ok => p.fg,
                        };
                        let outcome = match (r.outcome, &r.detail) {
                            (Outcome::Running, _) => text("running").to_string(),
                            (Outcome::Ok, _) => text("ok").to_string(),
                            (Outcome::Cancelled, _) => text("cancelled").to_string(),
                            (Outcome::Failed, Some(code)) => format!("{} {code}", text("failed")),
                            (Outcome::Failed, None) => text("failed").to_string(),
                        };
                        div()
                            .id(("lspconsole-row", r.seq as usize))
                            .w_full()
                            .h(metrics::row())
                            .px_2()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .text_color(color)
                            .hover(|d| d.bg(p.hover))
                            .child(
                                div()
                                    .debug_selector(|| "lspconsole-time".to_owned())
                                    .flex_none()
                                    .whitespace_nowrap()
                                    .text_color(p.fg_subtle)
                                    .child(clock(r.started)),
                            )
                            .child(div().flex_1().min_w_0().truncate().child(r.method.clone()))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(64.))
                                    .flex()
                                    .justify_end()
                                    .child(r.duration_ms.map(duration).unwrap_or_default()),
                            )
                            .child(div().flex_none().w(px(110.)).truncate().child(outcome))
                    })
                    .collect()
            })
            .track_scroll(&self.scroll)
            .flex_1()
            .min_h_0()
            .font_family(theme::CODE_FONT)
            .text_size(metrics::fs_code())
            .into_any_element()
        };
        let menu = self.picker.map(|at| {
            let items: Vec<crate::ctxpop::Row> = self
                .servers
                .iter()
                .enumerate()
                .map(|(i, s)| crate::ctxpop::Row::item(i, Self::server_label(s)).active(Some(s.id) == self.chosen))
                .collect();
            let ids: Vec<ServerId> = self.servers.iter().map(|s| s.id).collect();
            let (pick, close) = (cx.entity(), cx.entity());
            crate::ctxpop::menu(
                "lspconsole-servers",
                at,
                &items,
                move |i| {
                    let panel = pick.clone();
                    let id = ids[i];
                    Box::new(move |_, _, cx| {
                        panel.update(cx, |this, cx| {
                            this.picker = None;
                            this.choose(id, cx)
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.picker = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element()
        });
        div()
            .id("lspconsole")
            .key_context("LspConsole")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &LineUp, _, cx| this.scroll_by(true, 1, cx)))
            .on_action(cx.listener(|this, _: &LineDown, _, cx| this.scroll_by(false, 1, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.scroll_by(true, PAGE, cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.scroll_by(false, PAGE, cx)))
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(toolbar)
            .child(body)
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn durations_read_in_ms_then_seconds() {
        assert_eq!(duration(12), "12 ms");
        assert_eq!(duration(1500), "1.5 s");
    }
}
