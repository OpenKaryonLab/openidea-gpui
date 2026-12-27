//! Modal questions and the one-line notice. Owned by the workspace but reachable from every view
//! through its entity, so a view never has to update the workspace while the workspace updates it.

use crate::theme::{self, metrics};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::{cell::Cell, rc::Rc};

pub type Answer = Box<dyn FnOnce(Option<String>, &mut Window, &mut App)>;

pub struct Choice {
    pub label: &'static str,
    pub primary: bool,
    pub danger: bool,
    run: Option<Answer>,
}

impl Choice {
    pub fn new(label: &'static str, run: impl FnOnce(Option<String>, &mut Window, &mut App) + 'static) -> Self {
        Self { label, primary: false, danger: false, run: Some(Box::new(run)) }
    }

    pub fn cancel() -> Self {
        Self { label: "Cancel", primary: false, danger: false, run: None }
    }

    pub fn primary(mut self) -> Self {
        self.primary = true;
        self
    }

    pub fn primary_if(mut self, primary: bool) -> Self {
        self.primary = primary;
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

pub struct Prompt {
    pub title: String,
    pub body: String,
    /// A text field with this initial value, handed to the chosen answer.
    pub input: Option<String>,
    pub choices: Vec<Choice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warning,
    Error,
}

const TICK: std::time::Duration = std::time::Duration::from_millis(250);
const BALLOON_MS: u64 = 10_000;
const STICKY_MS: u64 = 5 * 60 * 1000;
const MAX_BALLOONS: usize = 3;
const MAX_LOG: usize = 200;

pub type NoticeAction = Rc<dyn Fn(&mut Window, &mut App)>;

/// A notification as the log keeps it; the balloon on screen is the same entry until its time runs out.
pub struct Entry {
    pub id: u64,
    pub level: Level,
    pub text: String,
    pub read: bool,
    pub actions: Vec<(&'static str, NoticeAction)>,
    /// Milliseconds the balloon still shows; `None` once it is gone.
    pub left: Option<u64>,
    pub hover: bool,
    /// The local time it was raised, as `HH:MM`.
    pub time: String,
}

pub struct Overlay {
    log: Vec<Entry>,
    log_open: bool,
    next_id: u64,
    ticker: Option<Task<()>>,
    window_active: bool,
    activation: Option<Subscription>,
    prompt: Option<Prompt>,
    /// An option under the question, read by its answers.
    option: Option<(&'static str, Rc<Cell<bool>>)>,
    input: Option<Entity<InputState>>,
    area: Option<Entity<TextareaState>>,
    /// A checkbox under the question, with the cell its state is kept in.
    check: Option<(&'static str, Rc<Cell<bool>>)>,
    notice: Option<(Level, String)>,
    focus: FocusHandle,
    restore: Option<FocusHandle>,
    /// The icon before the title.
    level: Option<Level>,
}

impl Overlay {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            log: Vec::new(),
            log_open: false,
            next_id: 0,
            ticker: None,
            window_active: true,
            activation: None,
            prompt: None,
            option: None,
            check: None,
            level: None,
            input: None,
            area: None,
            notice: None,
            focus: cx.focus_handle(),
            restore: None,
        }
    }

    /// As [`Self::ask`], with a checkbox under the text; the answers read `state`.
    pub fn ask_with_option(
        &mut self,
        prompt: Prompt,
        label: &'static str,
        state: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask(prompt, window, cx);
        self.option = Some((label, state));
    }

    pub fn ask(&mut self, prompt: Prompt, window: &mut Window, cx: &mut Context<Self>) {
        (self.area, self.option, self.check, self.level) = (None, None, None, None);
        self.restore = window.focused(cx).filter(|f| *f != self.focus);
        self.input = prompt.input.as_ref().map(|initial| {
            let state = cx.new(|cx| InputState::new(window, cx).default_value(initial.clone()));
            cx.subscribe_in(&state, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.choose_default(window, cx);
                }
            })
            .detach();
            state
        });
        match &self.input {
            Some(state) => state.update(cx, |state, cx| state.focus(window, cx)),
            None => window.focus(&self.focus, cx),
        }
        self.prompt = Some(prompt);
        cx.notify();
    }

    /// [`ask`](Self::ask) with a checkbox such as "Don't ask again"; the answers read `checked`.
    pub fn ask_with_check(
        &mut self,
        prompt: Prompt,
        label: &'static str,
        checked: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask(prompt, window, cx);
        self.check = Some((label, checked));
    }

    /// As [`Self::ask`], with the icon of `level` before the title.
    pub fn ask_with_level(&mut self, prompt: Prompt, level: Level, window: &mut Window, cx: &mut Context<Self>) {
        self.ask(prompt, window, cx);
        self.level = Some(level);
    }

    pub fn level(&self) -> Option<Level> {
        self.level
    }

    /// A question whose answer is a message of several lines: Enter adds a line, a button answers.
    pub fn ask_message(&mut self, prompt: Prompt, initial: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.restore = window.focused(cx).filter(|f| *f != self.focus);
        let state = cx.new(|cx| TextareaState::new(window, cx).default_value(initial.to_owned()));
        state.update(cx, |s, cx| s.focus(window, cx));
        self.area = Some(state);
        (self.input, self.option, self.check, self.level) = (None, None, None, None);
        self.prompt = Some(prompt);
        cx.notify();
    }

    pub fn area(&self) -> Option<&Entity<TextareaState>> {
        self.area.as_ref()
    }

    pub fn notify(&mut self, level: Level, text: impl Into<String>, cx: &mut Context<Self>) {
        self.notify_with(level, text, Vec::new(), cx);
    }

    /// A balloon (errors stay for five minutes of attention, the rest fade after ten seconds) that is also kept in the log.
    pub fn notify_with(
        &mut self,
        level: Level,
        text: impl Into<String>,
        actions: Vec<(&'static str, NoticeAction)>,
        cx: &mut Context<Self>,
    ) {
        self.push(level, text.into(), actions, false, cx);
    }

    /// An offer (Install, Download JDK): the balloon stays until the user acts or dismisses it.
    pub fn offer(
        &mut self,
        level: Level,
        text: impl Into<String>,
        actions: Vec<(&'static str, NoticeAction)>,
        cx: &mut Context<Self>,
    ) {
        self.push(level, text.into(), actions, true, cx);
    }

    fn push(
        &mut self,
        level: Level,
        text: String,
        actions: Vec<(&'static str, NoticeAction)>,
        stay: bool,
        cx: &mut Context<Self>,
    ) {
        self.notice = Some((level, text.clone()));
        let left = if stay {
            u64::MAX
        } else if level == Level::Error {
            STICKY_MS
        } else {
            BALLOON_MS
        };
        self.next_id += 1;
        self.log.push(Entry {
            id: self.next_id,
            level,
            text,
            read: self.log_open,
            actions,
            left: Some(left),
            hover: false,
            time: jiff::Zoned::now().strftime("%H:%M").to_string(),
        });
        if self.log.len() > MAX_LOG {
            self.log.remove(0);
        }
        self.run_ticker(cx);
        cx.notify();
    }

    /// Balloons on screen, oldest first; at most three.
    pub fn balloons(&self) -> Vec<&Entry> {
        let shown: Vec<_> = self.log.iter().filter(|e| e.left.is_some()).collect();
        shown[shown.len().saturating_sub(MAX_BALLOONS)..].to_vec()
    }

    pub fn log(&self) -> &[Entry] {
        &self.log
    }

    pub fn unread(&self) -> usize {
        self.log.iter().filter(|e| !e.read).count()
    }

    pub fn log_open(&self) -> bool {
        self.log_open
    }

    pub fn toggle_log(&mut self, cx: &mut Context<Self>) {
        self.log_open = !self.log_open;
        if self.log_open {
            self.log.iter_mut().for_each(|e| e.read = true);
        }
        cx.notify();
    }

    pub fn close_log(&mut self, cx: &mut Context<Self>) {
        if self.log_open {
            self.log_open = false;
            cx.notify();
        }
    }

    pub fn clear_log(&mut self, cx: &mut Context<Self>) {
        self.log.clear();
        cx.notify();
    }

    pub fn remove_entry(&mut self, id: u64, cx: &mut Context<Self>) {
        self.log.retain(|e| e.id != id);
        cx.notify();
    }

    /// The clock of the balloons runs only while the window is active (IDEA's smart fade-out).
    pub fn set_window_active(&mut self, active: bool) {
        self.window_active = active;
    }

    pub fn dismiss_balloon(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(e) = self.log.iter_mut().find(|e| e.id == id) {
            e.left = None;
            cx.notify();
        }
    }

    /// An offer is taken once: the log entry keeps its text but not the buttons.
    pub fn take_action(&mut self, id: u64, index: usize) -> Option<NoticeAction> {
        let e = self.log.iter_mut().find(|e| e.id == id)?;
        let run = e.actions.get(index).map(|a| a.1.clone());
        e.actions.clear();
        run
    }

    pub fn hover_balloon(&mut self, id: u64, hover: bool, cx: &mut Context<Self>) {
        if let Some(e) = self.log.iter_mut().find(|e| e.id == id).filter(|e| e.hover != hover) {
            e.hover = hover;
            cx.notify();
        }
    }

    fn run_ticker(&mut self, cx: &mut Context<Self>) {
        if self.ticker.is_some() {
            return;
        }
        self.ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let more = this.update(cx, |this, cx| {
                    let step = TICK.as_millis() as u64;
                    let mut changed = false;
                    let active = this.window_active;
                    for e in this.log.iter_mut().filter(|e| !e.hover && active) {
                        if let Some(left) = e.left {
                            e.left = left.checked_sub(step).filter(|l| *l > 0);
                            changed |= e.left.is_none();
                        }
                    }
                    let more = this.log.iter().any(|e| e.left.is_some());
                    if !more {
                        this.ticker = None;
                    }
                    if changed {
                        cx.notify();
                    }
                    more
                });
                if !more.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    pub fn notice(&self) -> Option<&(Level, String)> {
        self.notice.as_ref()
    }

    pub fn clear_notice(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        cx.notify();
    }

    pub fn title(&self) -> Option<&str> {
        self.prompt.as_ref().map(|p| p.title.as_str())
    }

    pub fn body(&self) -> Option<&str> {
        self.prompt.as_ref().map(|p| p.body.as_str())
    }

    pub fn labels(&self) -> Vec<&'static str> {
        self.prompt.iter().flat_map(|p| p.choices.iter().map(|c| c.label)).collect()
    }

    pub fn input(&self) -> Option<&Entity<InputState>> {
        self.input.as_ref()
    }

    pub fn is_open(&self) -> bool {
        self.prompt.is_some()
    }

    /// With a prompt open the focus is not taken; this handle gets it when the prompt closes.
    pub fn keep_focus_for(&mut self, handle: FocusHandle) -> bool {
        let open = self.prompt.is_some();
        if open {
            self.restore = Some(handle);
        }
        open
    }

    fn choose_default(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.prompt.as_ref().and_then(|p| p.choices.iter().find(|c| c.primary)).map(|c| c.label);
        if let Some(label) = first {
            self.choose(label, window, cx);
        }
    }

    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt = None;
        self.option = None;
        self.input = None;
        self.area = None;
        if let Some(handle) = self.restore.take() {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// Picks the answer with this label; its action runs after the prompt is gone.
    pub fn choose(&mut self, label: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut prompt) = self.prompt.take() else { return };
        self.option = None;
        let text = match (self.input.take(), self.area.take()) {
            (Some(state), _) => Some(state.read(cx).value().to_string()),
            (None, Some(area)) => Some(area.read(cx).value().to_string()),
            _ => None,
        };
        if let Some(handle) = self.restore.take() {
            window.focus(&handle, cx);
        }
        cx.notify();
        let run = prompt.choices.iter_mut().find(|c| c.label == label).and_then(|c| c.run.take());
        if let Some(run) = run {
            window.defer(cx, move |window, cx| run(text, window, cx));
        }
    }
}

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.activation.is_none() {
            self.activation =
                Some(cx.observe_window_activation(window, |this, window, _| {
                    this.window_active = window.is_window_active()
                }));
        }
        let p = *theme::palette(cx);
        let card = |e: &Entry, cx: &mut Context<Self>| {
            let (bg, border) = match e.level {
                Level::Error => (p.feedback_error, p.feedback_error_border),
                Level::Warning => (p.feedback_warning, p.feedback_warning_border),
                Level::Info => (p.feedback_info, p.feedback_info_border),
            };
            let id = e.id;
            let actions = e.actions.iter().enumerate().map(|(i, (label, _))| {
                Button::new(("balloon-action", i)).small().label(crate::locale::text(label)).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.dismiss_balloon(id, cx);
                        if let Some(run) = this.take_action(id, i) {
                            run(window, cx);
                        }
                    },
                ))
            });
            div()
                .id(("balloon", id as usize))
                .debug_selector(move || format!("balloon-{id}"))
                .occlude()
                .w(px(360.))
                .p_2()
                .gap_1()
                .flex()
                .flex_col()
                .rounded(px(6.))
                .border_1()
                .border_color(border)
                .bg(bg)
                .text_color(p.fg)
                .on_hover(cx.listener(move |this, hover: &bool, _, cx| this.hover_balloon(id, *hover, cx)))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(crate::locale::text(&e.text)))
                        .child(
                            div()
                                .id(("balloon-close", id as usize))
                                .debug_selector(move || format!("balloon-close-{id}"))
                                .size(px(18.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(3.))
                                .cursor_pointer()
                                .hover(|d| d.bg(p.hover))
                                .child("\u{00d7}")
                                .on_click(cx.listener(move |this, _, _, cx| this.dismiss_balloon(id, cx))),
                        ),
                )
                .when(!e.actions.is_empty(), |d| d.child(div().flex().flex_row().flex_wrap().gap_1().children(actions)))
        };
        let stack = {
            let cards: Vec<_> = self.balloons().into_iter().map(|e| card(e, cx)).collect();
            div().absolute().right(px(78.)).bottom(px(46.)).flex().flex_col().items_end().gap_2().children(cards)
        };
        let log = self.log_open.then(|| {
            let rows = self.log.iter().rev().map(|e| {
                let id = e.id;
                let actions = e.actions.iter().enumerate().map(|(i, (label, _))| {
                    Button::new(("log-action", i + id as usize * 100))
                        .small()
                        .label(crate::locale::text(label))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(run) = this.take_action(id, i) {
                                run(window, cx);
                            }
                        }))
                });
                div()
                    .id(("log-entry", id as usize))
                    .debug_selector(move || format!("log-entry-{id}"))
                    .px_2()
                    .py_1()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .text_color(match e.level {
                                Level::Error => p.danger,
                                Level::Warning => p.warning,
                                Level::Info => p.fg,
                            })
                            .child(div().flex_1().min_w_0().child(crate::locale::text(&e.text)))
                            .child(div().text_color(p.fg_muted).text_size(metrics::fs_small()).child(e.time.clone()))
                            .child(
                                div()
                                    .id(("log-close", id as usize))
                                    .debug_selector(move || format!("log-close-{id}"))
                                    .cursor_pointer()
                                    .child("\u{00d7}")
                                    .on_click(cx.listener(move |this, _, _, cx| this.remove_entry(id, cx))),
                            ),
                    )
                    .when(!e.actions.is_empty(), |d| {
                        d.child(div().flex().flex_row().flex_wrap().gap_1().children(actions))
                    })
            });
            div()
                .id("notification-log")
                .occlude()
                .on_mouse_down_out(
                    cx.listener(|_, _, window, cx| cx.defer_in(window, |this, _, cx| this.close_log(cx))),
                )
                .absolute()
                .right(metrics::stripe_width())
                .top(metrics::titlebar())
                .w(metrics::LOG_WIDTH.min(
                    (window.fully_visible_bounds().size.width - metrics::stripe_width() * 2.)
                        .max(metrics::stripe_width()),
                ))
                .max_h(
                    metrics::LOG_HEIGHT.min(
                        (window.fully_visible_bounds().size.height - metrics::titlebar() - metrics::statusbar())
                            .max(metrics::row()),
                    ),
                )
                .overflow_y_scroll()
                .rounded(px(6.))
                .border_1()
                .border_color(p.border_popup)
                .bg(p.popup)
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(crate::locale::text("Notifications")))
                        .child(
                            div()
                                .id("log-clear")
                                .debug_selector(|| "log-clear".into())
                                .cursor_pointer()
                                .text_color(p.fg_muted)
                                .child(crate::locale::text("Clear All"))
                                .on_click(cx.listener(|this, _, _, cx| this.clear_log(cx))),
                        ),
                )
                .children(rows)
                .when(self.log.is_empty(), |d| {
                    d.child(div().px_2().py_1().text_color(p.fg_muted).child(crate::locale::text("No notifications")))
                })
        });
        let Some(prompt) = &self.prompt else {
            return div().when(log.is_some(), |d| d.absolute().inset_0()).child(stack).children(log).into_any_element();
        };
        let buttons = prompt.choices.iter().enumerate().map(|(i, c)| {
            let label = c.label;
            let mut b = Button::new(("choice", i))
                .debug_selector(move || format!("prompt-choice-{i}"))
                .label(crate::locale::text(label));
            if c.primary {
                b = b.primary();
            }
            if c.danger {
                b = b.danger();
            }
            b.on_click(cx.listener(move |this, _, window, cx| this.choose(label, window, cx)))
        });
        // The overlay is the last child of a column: without its own place it has no height below everything else.
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(stack)
            .children(log)
            .child(
                div()
                    .id("prompt-scrim")
                    .absolute()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(p.scrim)
                    .track_focus(&self.focus)
                    .occlude()
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        let single = this.prompt.as_ref().is_some_and(|p| p.choices.len() == 1);
                        match event.keystroke.key.as_str() {
                            "escape" => this.dismiss(window, cx),
                            "enter" if single && this.focus.is_focused(window) => this.choose_default(window, cx),
                            _ => {}
                        }
                    }))
                    .child(
                        div()
                            .debug_selector(|| "prompt-card".into())
                            .w(px(420.).min((window.viewport_size().width - px(24.)).max(px(150.))))
                            .p_4()
                            .gap_3()
                            .flex()
                            .flex_col()
                            .rounded(metrics::DIALOG_RADIUS)
                            .border_1()
                            .border_color(p.border_popup)
                            .bg(p.dialog)
                            .text_color(p.fg)
                            .shadow_lg()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg_strong)
                                    .children(self.level.map(|level| {
                                        let name = match level {
                                            Level::Error => "error",
                                            Level::Warning => "warning",
                                            Level::Info => "info",
                                        };
                                        div().flex_none().child(crate::icons::icon(name, metrics::ICON, cx))
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .whitespace_normal()
                                            .child(crate::locale::text(&prompt.title)),
                                    ),
                            )
                            .child(
                                div()
                                    .id("prompt-body")
                                    .max_h(px(240.))
                                    .overflow_y_scroll()
                                    .text_color(p.fg_secondary)
                                    .whitespace_normal()
                                    .child(crate::locale::text(&prompt.body)),
                            )
                            .children(self.option.as_ref().map(|(label, state)| {
                                let on = state.clone();
                                div().debug_selector(|| "prompt-option".into()).child(
                                    Checkbox::new("prompt-option")
                                        .checked(state.get())
                                        .label(crate::locale::text(label))
                                        .on_click(cx.listener(move |_, checked: &bool, _, cx| {
                                            on.set(*checked);
                                            cx.notify();
                                        })),
                                )
                            }))
                            .children(self.input.as_ref().map(Input::new))
                            .children(self.area.as_ref().map(|a| Textarea::new(a).h(px(120.))))
                            .children(self.check.clone().map(|(label, checked)| {
                                div().debug_selector(|| "prompt-check".into()).child(
                                    Checkbox::new("prompt-check")
                                        .label(crate::locale::text(label))
                                        .checked(checked.get())
                                        .on_click(cx.listener(move |_, on: &bool, _, cx| {
                                            checked.set(*on);
                                            cx.notify();
                                        })),
                                )
                            }))
                            .child(div().flex().flex_row().flex_wrap().justify_end().gap_2().children(buttons)),
                    ),
            )
            .into_any_element()
    }
}
