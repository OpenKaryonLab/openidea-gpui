//! The terminal: a VT engine (`alacritty_terminal`) behind a GPUI view, and the tool window with its tabs.
//!
//! Output reaches the view through a bounded [`pipe`]: the host thread that reads the pty blocks
//! when the UI falls behind, so a flood (`yes`) costs time, not memory. The view drains the pipe
//! in budgeted batches, one repaint per batch; the grid keeps at most [`SCROLLBACK`] lines.

mod images;

use crate::backend::{Backend, BackendEvent};
use crate::ctxpop;
use crate::findbar::{Closed, FindBar};
use crate::icons;
use crate::links::{self, Link};
use crate::plugins::console::Look;
use crate::serial::Serial;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Grid, Scroll};
use alacritty_terminal::index::{Column, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Processor, Rgb};
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeEvent, TerminalId};
use ide_host::ops::{self, Channel};
use ide_terminal::TerminalOptions;
use std::cell::{Cell as StdCell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::time::Duration;

pub const SCROLLBACK: usize = 10_000;
const QUEUED_CHUNKS: usize = 256;
const BATCH_BYTES: usize = 256 * 1024;
const FRAME: Duration = Duration::from_millis(8);

actions!(terminal, [Tab, BackTab, Interrupt, Find, NewTab]);

/// Key bindings that must beat the root's (tab moves focus, ctrl-c / cmd-c copy there).
fn bind_keys(cx: &mut App) {
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    let ctx = Some("Terminal");
    cx.bind_keys([
        KeyBinding::new("tab", Tab, ctx),
        KeyBinding::new("shift-tab", BackTab, ctx),
        KeyBinding::new("ctrl-c", Interrupt, ctx),
        // Ctrl+C and Ctrl+V belong to the shell.
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-c", input::Copy, ctx),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-v", input::Paste, ctx),
        KeyBinding::new("cmd-c", input::Copy, ctx),
        KeyBinding::new("cmd-v", input::Paste, ctx),
    ]);
    // Ctrl+C is the shell's own key there.
    if !cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("ctrl-shift-c", input::Copy, ctx),
            KeyBinding::new("ctrl-shift-v", input::Paste, ctx),
        ]);
    }
}

struct Bound;

impl Global for Bound {}

#[derive(Clone)]
pub struct Sink {
    tx: SyncSender<String>,
    wake: UnboundedSender<()>,
    armed: Arc<AtomicBool>,
}

pub struct Feed {
    rx: Receiver<String>,
    wake: UnboundedReceiver<()>,
    armed: Arc<AtomicBool>,
}

/// Starts a tab's process at the given columns and rows, sending its output to the sink.
type Spawn = Box<dyn FnOnce(u16, u16, Sink, &mut App) -> Task<ide_core::IdeResult<ide_terminal::TerminalInfo>>>;

pub fn pipe() -> (Sink, Feed) {
    let (tx, rx) = sync_channel(QUEUED_CHUNKS);
    let (wake_tx, wake) = unbounded();
    let armed = Arc::new(AtomicBool::new(false));
    (Sink { tx, wake: wake_tx, armed: armed.clone() }, Feed { rx, wake, armed })
}

impl Sink {
    /// Blocks while the queue is full; for host threads only.
    pub fn send(&self, text: String) {
        if self.tx.send(text).is_ok() {
            self.arm();
        }
    }

    /// Drops the text instead of blocking; for the UI thread.
    pub fn try_send(&self, text: String) {
        if self.tx.try_send(text).is_ok() {
            self.arm();
        }
    }

    fn arm(&self) {
        if !self.armed.swap(true, Ordering::SeqCst) {
            self.wake.unbounded_send(()).ok();
        }
    }
}

#[derive(Clone, Default)]
struct Proxy(Rc<RefCell<Vec<Event>>>);

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        self.0.borrow_mut().push(event);
    }
}

struct Dims {
    cols: usize,
    rows: usize,
}

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

pub type Send_ = Box<dyn Fn(String, &mut App)>;
pub type Resized = Box<dyn Fn(u16, u16, &mut App)>;
/// The most rows a line is followed up or down from the one asked about.
const MAX_WRAPPED: i32 = 50;

/// A printed line and where each of its characters sits, as (grid line, column).
struct WholeLine {
    first: i32,
    last: i32,
    text: String,
    cells: Vec<(i32, usize)>,
}

pub type LinkOpened = Rc<dyn Fn(Link, &mut App)>;
pub type IsFile = Rc<dyn Fn(&str) -> bool>;
/// The links of `loggerlinks::find` that lead somewhere.
pub type KnownClasses = Rc<dyn Fn(Vec<Link>, &App) -> Task<Vec<Link>>>;

/// Columns of a grid that does not wrap: longer lines are scrolled sideways.
const UNWRAPPED_COLS: u16 = 512;

struct InlinePicture {
    row: i32,
    col: usize,
    rows: usize,
    cols: usize,
    image: Rc<RefCell<Option<Arc<RenderImage>>>>,
    _decode: Task<()>,
}

pub struct TermView {
    graphics: images::Decoder,
    pictures: Vec<InlinePicture>,
    /// Painted pictures that left the grid, until their textures leave the GPU atlas.
    evicted: Vec<Arc<RenderImage>>,
    term: Term<Proxy>,
    parser: Processor,
    events: Rc<RefCell<Vec<Event>>>,
    send: Send_,
    resized: Resized,
    /// A plain pipe has no line discipline: show what is typed and send `\n` for enter.
    line_mode: bool,
    pub title: String,
    focus: FocusHandle,
    cell: Size2,
    bounds: Bounds<Pixels>,
    selecting: bool,
    scrolled: f32,
    /// Text the input method is composing; shown at the cursor, sent when committed.
    marked: Option<String>,
    task: Option<Task<()>>,
    opened: Option<LinkOpened>,
    /// Whether a path in the output is a file (terminals): such output also links names without an extension and
    /// results grouped under their file.
    is_file: Option<IsFile>,
    known_classes: Option<KnownClasses>,
    /// The line under the pointer whose logger classes were looked up last, and those the project has.
    classes: (String, Vec<Link>),
    /// The link under the pointer: the viewport row of its line, its column range, counted on over the rows the line
    /// wraps to, and what a plugin says about it.
    hover: Option<(i32, usize, usize, Option<String>)>,
    /// The window whose plugins may style this output and add links to it (Run consoles).
    pub(crate) plugin_rules: Option<Arc<str>>,
    down_at: Option<Point<Pixels>>,
    no_wrap: bool,
    hscroll: usize,
    viewport_cols: u16,
    /// The latched Scroll to End: new output keeps the view at the bottom until the user scrolls up.
    follow: bool,
    /// The query of the find bar: every match of it on screen is tinted, the selected one stronger.
    found: String,
    prefs: Prefs,
}

/// Settings › Tools › Terminal options a view applies as it runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    /// The cursor while the program has not asked for another one.
    pub cursor: CursorShape,
    /// Mouse clicks and the wheel go to programs that ask for them (vim, htop).
    pub mouse_reporting: bool,
    pub copy_on_selection: bool,
    /// The font family and size; `None`: the editor's.
    pub font: Option<(SharedString, f32)>,
    /// Multiple of the default line spacing.
    pub line_height: f32,
    /// Lines kept above the screen.
    pub scrollback: usize,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            cursor: CursorShape::Block,
            mouse_reporting: true,
            copy_on_selection: false,
            font: None,
            line_height: 1.,
            scrollback: SCROLLBACK,
        }
    }
}

impl Prefs {
    pub fn of(settings: &ide_core::workflow_settings::TerminalSettings) -> Self {
        let cursor = match settings.cursor_shape.as_str() {
            "underline" => CursorShape::Underline,
            "bar" => CursorShape::Beam,
            _ => CursorShape::Block,
        };
        let family = settings.font_family.trim();
        let font = (!settings.use_editor_font && !family.is_empty())
            .then(|| (SharedString::from(family.to_owned()), settings.font_size.clamp(6., 72.)));
        Self {
            cursor,
            mouse_reporting: settings.mouse_reporting,
            copy_on_selection: settings.copy_on_selection,
            font,
            line_height: if settings.use_editor_font || !settings.line_height.is_finite() {
                1.
            } else {
                settings.line_height.clamp(0.5, 3.)
            },
            scrollback: settings.scrollback_lines.min(MAX_SCROLLBACK) as usize,
        }
    }

    /// The family and size the grid is drawn in: the configured font, else the editor's.
    fn font(&self, theme: &gpui_kit::component::Theme) -> (SharedString, Pixels) {
        match &self.font {
            Some((family, size)) => (family.clone(), px(*size)),
            None => (theme.mono_font_family.clone(), theme.mono_font_size),
        }
    }
}

/// The most scrollback lines a terminal keeps, whatever the settings say.
pub const MAX_SCROLLBACK: u32 = 100_000;

#[derive(Clone, Copy)]
struct Size2 {
    w: Pixels,
    h: Pixels,
}

impl EventEmitter<()> for TermView {}

impl Focusable for TermView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TermView {
    pub fn new(send: Send_, resized: Resized, line_mode: bool, cx: &mut Context<Self>) -> Self {
        bind_keys(cx);
        cx.on_release(|this, cx| {
            this.evict(|_| false);
            this.release_pictures(None, cx);
        })
        .detach();
        let proxy = Proxy::default();
        let config = Config { scrolling_history: SCROLLBACK, ..Config::default() };
        Self {
            events: proxy.0.clone(),
            term: Term::new(config, &Dims { cols: 80, rows: 24 }, proxy),
            parser: Processor::new(),
            graphics: images::Decoder::default(),
            pictures: Vec::new(),
            evicted: Vec::new(),
            send,
            resized,
            line_mode,
            title: String::new(),
            focus: cx.focus_handle(),
            cell: Size2 { w: px(8.), h: px(16.) },
            bounds: Bounds::default(),
            selecting: false,
            scrolled: 0.,
            marked: None,
            task: None,
            opened: None,
            is_file: None,
            known_classes: None,
            classes: Default::default(),
            hover: None,
            plugin_rules: None,
            down_at: None,
            no_wrap: false,
            hscroll: 0,
            viewport_cols: 80,
            follow: true,
            found: String::new(),
            prefs: Prefs::default(),
        }
    }

    pub fn set_prefs(&mut self, prefs: Prefs, cx: &mut Context<Self>) {
        if self.prefs != prefs {
            self.apply_prefs(prefs);
            cx.notify();
        }
    }

    fn apply_prefs(&mut self, prefs: Prefs) {
        if prefs.scrollback != self.prefs.scrollback {
            self.term.set_options(Config { scrolling_history: prefs.scrollback, ..Config::default() });
        }
        self.prefs = prefs;
    }

    pub fn prefs(&self) -> &Prefs {
        &self.prefs
    }

    pub fn size(&self) -> (u16, u16) {
        (self.term.columns() as u16, self.term.screen_lines() as u16)
    }

    pub fn grid(&self) -> &Grid<Cell> {
        self.term.grid()
    }

    pub fn history(&self) -> usize {
        self.term.history_size()
    }

    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    /// Everything the terminal holds, scrollback included, rows joined by newlines.
    pub fn text(&self) -> String {
        let (top, bottom) = (self.term.topmost_line(), self.term.bottommost_line());
        self.term.bounds_to_string(GridPoint::new(top, Column(0)), GridPoint::new(bottom, self.term.last_column()))
    }

    /// Clears the screen, the scrollback and the modes, as a new terminal has them.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.process("\x1bc\x1b[3J", cx);
    }

    pub fn attach(&mut self, feed: Feed, cx: &mut Context<Self>) {
        let Feed { rx, mut wake, armed } = feed;
        self.task = Some(cx.spawn(async move |this, cx| {
            while wake.next().await.is_some() {
                armed.store(false, Ordering::SeqCst);
                loop {
                    let mut batch = String::new();
                    let mut closed = false;
                    while batch.len() < BATCH_BYTES {
                        match rx.try_recv() {
                            Ok(chunk) => batch.push_str(&chunk),
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Disconnected) => {
                                closed = true;
                                break;
                            }
                        }
                    }
                    if batch.is_empty() {
                        break;
                    }
                    if this.update(cx, |this, cx| this.process(&batch, cx)).is_err() {
                        return;
                    }
                    if closed {
                        break;
                    }
                    if batch.len() >= BATCH_BYTES {
                        cx.background_executor().timer(FRAME).await;
                    }
                }
            }
        }));
    }

    fn advance_text(&mut self, bytes: &[u8]) {
        if self.pictures.is_empty() {
            self.parser.advance(&mut self.term, bytes);
            return;
        }
        let before = self.history();
        let last = i32::from(self.size().1) - 1;
        let cell = |grid: &Grid<Cell>, row: i32| std::ptr::from_ref(&grid[GridPoint::new(Line(row), Column(0))]);
        let bottom = cell(self.grid(), last);
        self.parser.advance(&mut self.term, bytes);
        let history = self.history();
        let mut shift = history.saturating_sub(before);
        if history == self.prefs.scrollback || self.term.mode().contains(TermMode::ALT_SCREEN) {
            // A full ring scrolls without increasing history, including on soft wraps.
            // Alacritty rotates the rows. Compare addresses only, never dereference a
            // pointer after feeding the parser. Release images if that row disappeared.
            let lines = bytes.iter().filter(|b| **b == b'\n').count();
            let capacity = history + self.size().1 as usize;
            if lines >= capacity {
                self.evict(|_| false);
                return;
            }
            let Some(moved) =
                (shift..capacity).take(bytes.len() + 1).find(|&n| cell(self.grid(), last - n as i32) == bottom)
            else {
                self.evict(|_| false);
                return;
            };
            shift = moved;
        }
        self.evict(|picture| {
            picture.row -= shift as i32;
            picture.row + picture.rows as i32 > -(history as i32)
        });
    }

    fn evict(&mut self, mut keep: impl FnMut(&mut InlinePicture) -> bool) {
        let evicted = &mut self.evicted;
        self.pictures.retain_mut(|picture| {
            let kept = keep(picture);
            if !kept && let Some(image) = picture.image.borrow().clone() {
                evicted.push(image);
            }
            kept
        });
    }

    /// `window` is the one being updated, which `App::drop_image` cannot reach on its own.
    fn release_pictures(&mut self, mut window: Option<&mut Window>, cx: &mut App) {
        for image in self.evicted.drain(..) {
            cx.drop_image(image, window.as_deref_mut());
        }
    }

    fn place_picture(&mut self, picture: images::Picture, cx: &mut Context<Self>) {
        let point = self.grid().cursor.point;
        let (width, height) = self.size();
        let cols = picture
            .cols
            .unwrap_or_else(|| picture.width.div_ceil(f32::from(self.cell.w).ceil().max(1.) as usize))
            .clamp(1, (width as usize).saturating_sub(point.column.0).max(1));
        let rows = picture
            .rows
            .unwrap_or_else(|| picture.height.div_ceil(f32::from(self.cell.h).ceil().max(1.) as usize))
            .clamp(1, height as usize);
        let advance = picture.advance;
        // Drop the task together with its anchor. No detached queue of pending decodes.
        if self.pictures.len() >= 8 {
            let mut first = true;
            self.evict(|_| !std::mem::take(&mut first));
        }
        let image = Rc::new(RefCell::new(None));
        let slot = image.clone();
        let task = cx.background_spawn(async move {
            let mut rgba = picture.decode()?;
            for pixel in rgba.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2); // GPUI stores BGRA.
            }
            Some(Arc::new(RenderImage::new(vec![::image::Frame::new(rgba)])))
        });
        let decode = cx.spawn(async move |this, cx| {
            let result = task.await;
            *slot.borrow_mut() = result;
            this.update(cx, |_, cx| cx.notify()).ok();
        });
        self.pictures.push(InlinePicture {
            row: point.line.0,
            col: point.column.0,
            rows,
            cols,
            image,
            _decode: decode,
        });
        if advance {
            self.advance_text(&b"\r\n".repeat(rows));
        }
    }

    #[cfg(feature = "test-support")]
    pub fn picture_images(&self) -> Vec<Arc<RenderImage>> {
        self.pictures.iter().filter_map(|p| p.image.borrow().clone()).collect()
    }

    #[cfg(feature = "test-support")]
    pub fn picture_positions(&self) -> Vec<(i32, usize)> {
        self.pictures.iter().filter(|p| p.image.borrow().is_some()).map(|p| (p.row, p.col)).collect()
    }

    pub fn process(&mut self, text: &str, cx: &mut Context<Self>) {
        if !self.graphics.active() && !text.as_bytes().contains(&27) {
            self.advance_text(text.as_bytes());
        } else {
            for part in self.graphics.feed(text.as_bytes()) {
                match part {
                    images::Part::Text(bytes) => self.advance_text(&bytes),
                    images::Part::Clear => self.evict(|_| false),
                    images::Part::Reply(reply) => (self.send)(reply, cx),
                    images::Part::Picture(picture) => self.place_picture(picture, cx),
                }
            }
        }
        if self.follow {
            self.term.scroll_display(Scroll::Bottom);
        }
        let events: Vec<Event> = self.events.borrow_mut().drain(..).collect();
        for event in events {
            match event {
                Event::PtyWrite(reply) => (self.send)(reply, cx),
                Event::Title(title) => self.title = title,
                Event::ResetTitle => self.title.clear(),
                Event::ClipboardStore(_, text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                Event::ColorRequest(index, format) => {
                    let color = self.palette(index, cx);
                    (self.send)(format(color), cx);
                }
                Event::TextAreaSizeRequest(format) => {
                    let (cols, rows) = self.size();
                    let size = WindowSize {
                        num_lines: rows,
                        num_cols: cols,
                        cell_width: f32::from(self.cell.w) as u16,
                        cell_height: f32::from(self.cell.h) as u16,
                    };
                    (self.send)(format(size), cx);
                }
                _ => {}
            }
        }
        // A hidden view does not paint, so it does not release its pictures either.
        if self.evicted.len() > 8 {
            self.release_pictures(None, cx);
        }
        cx.emit(());
        cx.notify();
    }

    /// Typed or pasted text to the process.
    pub fn marked(&self) -> Option<&str> {
        self.marked.as_deref()
    }

    pub fn write(&mut self, text: String, cx: &mut Context<Self>) {
        self.marked = None;
        self.term.selection = None;
        self.follow = true;
        self.term.scroll_display(Scroll::Bottom);
        if self.line_mode {
            self.process(&text.replace('\r', "\r\n"), cx);
            (self.send)(text.replace('\r', "\n"), cx);
        } else {
            (self.send)(text, cx);
        }
    }

    /// The selected text, when there is any.
    pub fn selection(&self) -> Option<String> {
        self.term.selection_to_string().filter(|t| !t.is_empty())
    }

    /// Selects everything the terminal holds, scrollback included.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let top = GridPoint::new(self.term.topmost_line(), Column(0));
        let bottom = GridPoint::new(self.term.bottommost_line(), self.term.last_column());
        let mut selection = Selection::new(SelectionType::Simple, top, Side::Left);
        selection.update(bottom, Side::Right);
        self.term.selection = Some(selection);
        cx.notify();
    }

    /// Whether the program gets the clicks.
    pub fn takes_mouse(&self) -> bool {
        self.prefs.mouse_reporting && self.term.mode().intersects(TermMode::MOUSE_MODE)
    }

    pub fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.term.selection_to_string().filter(|t| !t.is_empty()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        } else if !cfg!(target_os = "macos") && self.term.mode().intersects(TermMode::MOUSE_MODE) {
            // A program that tracks the mouse keeps its own selection and copies it on ^C.
            self.write("\x03".into(), cx);
        }
    }

    /// Whether the program asked for pasted text to be bracketed (it reads input as an editor does).
    pub fn bracketed_paste(&self) -> bool {
        self.term.mode().contains(TermMode::BRACKETED_PASTE)
    }

    /// Sends `text` to the program, in order with the keys typed into this view.
    pub fn input(&self, text: String, cx: &mut App) {
        (self.send)(text, cx);
    }

    pub fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else { return };
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            // An embedded end marker would let pasted text escape the bracket.
            let text = text.replace("\x1b[201~", "");
            self.write(format!("\x1b[200~{text}\x1b[201~"), cx);
        } else {
            self.write(text, cx);
        }
    }

    pub fn resize(&mut self, cols: u16, rows: u16, cx: &mut App) {
        if self.size() != (cols, rows) {
            if cols != self.size().0 {
                // Reflow can split the anchor's logical line at an arbitrary cell.
                self.evict(|_| false);
            }
            let cursor = self.grid().cursor.point.line.0;
            let before = self.history();
            self.term.resize(Dims { cols: cols as usize, rows: rows as usize });
            self.reclaim_blank_rows(before, cols as usize, rows as usize);
            let shift = self.grid().cursor.point.line.0 - cursor;
            let history = self.history() as i32;
            self.evict(|picture| {
                picture.row += shift;
                picture.row < rows as i32 && picture.row + picture.rows as i32 > -history
            });
            (self.resized)(cols, rows, cx);
        }
    }

    /// Reflowing a narrower grid pushes the head of a wrapped line into the scrollback while blank rows stay below
    /// the cursor; growing and shrinking the height again takes those blank rows instead. The rows below the cursor
    /// that hold text and a view scrolled up stay as they are; the cursors follow their text.
    /// shortcut: with the scrollback full the history size does not grow, so nothing is reclaimed then.
    fn reclaim_blank_rows(&mut self, history_before: usize, cols: usize, rows: usize) {
        let pushed = self.history().saturating_sub(history_before);
        if pushed == 0 || self.display_offset() > 0 {
            return;
        }
        let cursor = self.term.grid().cursor.point.line.0.max(0) as usize;
        let blank = (cursor + 1..rows).rev().take_while(|r| self.row_is_blank(Line(*r as i32))).count();
        let take = pushed.min(blank);
        if take == 0 {
            return;
        }
        self.term.resize(Dims { cols, rows: rows + take });
        self.term.resize(Dims { cols, rows });
    }

    fn set_grid(&mut self, cols: u16, rows: u16, cell: Size2, bounds: Bounds<Pixels>, cx: &mut App) {
        self.cell = cell;
        self.bounds = bounds;
        self.viewport_cols = cols;
        self.hscroll = self.hscroll.min(self.max_hscroll());
        self.resize(if self.no_wrap { cols.max(UNWRAPPED_COLS) } else { cols }, rows, cx);
    }

    fn max_hscroll(&self) -> usize {
        if self.no_wrap { (self.term.columns()).saturating_sub(self.viewport_cols as usize) } else { 0 }
    }

    /// Clicking a link in the output calls `opened`.
    pub fn on_link(&mut self, opened: LinkOpened) {
        self.opened = Some(opened);
    }

    /// The output may name classes: `known` tells which of them the project has.
    pub fn look_up_classes(&mut self, known: KnownClasses) {
        self.known_classes = Some(known);
    }

    /// Looks the logger classes of the line at `position` up, once while the pointer stays on it.
    fn hover_classes(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(known) = self.known_classes.clone() else { return };
        let Some(line) = self.printed_line(self.cell_at(position).0.line) else { return };
        if line.text == self.classes.0 {
            return;
        }
        self.classes = (line.text.clone(), Vec::new());
        let found = crate::loggerlinks::find(&line.text, &links::find_links(&line.text));
        if found.is_empty() {
            return;
        }
        let known = known(found, cx);
        cx.spawn(async move |this, cx| {
            let known = known.await;
            this.update(cx, |this, cx| {
                if this.classes.0 == line.text && !known.is_empty() {
                    this.classes.1 = known;
                    this.hover_link(position, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn hover_link(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let hover = self.link_at(position, cx).map(|(row, s, e, link)| {
            let tooltip = if let Link::Plugin { tooltip, .. } = link { tooltip } else { None };
            (row, s, e, tooltip)
        });
        if hover != self.hover {
            self.hover = hover;
            cx.notify();
        }
    }

    pub fn check_files(&mut self, is_file: IsFile) {
        self.is_file = Some(is_file);
    }

    /// The links of a terminal's line besides those its text alone tells.
    fn terminal_links(&self, line: &WholeLine, found: &[Link]) -> Vec<Link> {
        let Some(is_file) = &self.is_file else { return Vec::new() };
        let mut next = line.first;
        let mut above = || {
            next = Some(next - 1).filter(|l| *l >= self.term.topmost_line().0)?;
            let line = self.whole_line(Line(next));
            next = line.first;
            Some(line.text)
        };
        let grouped = crate::termlinks::grouped(&line.text, &mut above)
            .filter(|g| found.iter().all(|l| l.range().0 >= g.range().1));
        let located = crate::termlinks::located(&line.text, found).into_iter();
        let located = located.filter(|l| matches!(l, Link::File { target, .. } if is_file(&target.path)));
        grouped.into_iter().chain(located).collect()
    }

    pub fn set_soft_wrap(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.no_wrap == !on {
            return;
        }
        self.no_wrap = !on;
        self.hscroll = 0;
        let (_, rows) = self.size();
        let cols = if on { self.viewport_cols } else { self.viewport_cols.max(UNWRAPPED_COLS) };
        self.resize(cols, rows, cx);
        cx.notify();
    }

    pub fn soft_wrap(&self) -> bool {
        !self.no_wrap
    }

    pub fn hscroll(&self) -> usize {
        self.hscroll
    }

    /// Erases the screen and the scrollback.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.process("\x1bc", cx);
        cx.notify();
    }

    /// Window position of the centre of the cell at viewport (`row`, `col`).
    pub fn position_of(&self, row: usize, col: usize) -> Point<Pixels> {
        self.bounds.origin + point(self.cell.w * (col as f32 + 0.5), self.cell.h * (row as f32 + 0.5))
    }

    pub fn unselect(&mut self) {
        self.term.selection = None;
    }

    pub fn following(&self) -> bool {
        self.follow
    }

    pub fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.follow = true;
        self.term.scroll_display(Scroll::Bottom);
        cx.notify();
    }

    /// Every cell is a space on the default background with no attribute.
    fn row_is_blank(&self, line: Line) -> bool {
        let grid = self.term.grid();
        (0..self.term.columns()).all(|c| {
            let cell = &grid[GridPoint::new(line, Column(c))];
            cell.c == ' ' && cell.flags.is_empty() && cell.bg == Color::Named(NamedColor::Background)
        })
    }

    fn line_text(&self, line: Line) -> String {
        let grid = self.term.grid();
        (0..self.term.columns()).map(|c| grid[GridPoint::new(line, Column(c))].c).collect()
    }

    /// The printed line `line` is part of, put together from the rows it wrapped to.
    fn whole_line(&self, line: Line) -> WholeLine {
        let grid = self.term.grid();
        let last = Column(self.term.columns() - 1);
        let wraps = |l: i32| grid[GridPoint::new(Line(l), last)].flags.contains(Flags::WRAPLINE);
        let (top, bottom) = (self.term.topmost_line().0, self.term.bottommost_line().0);
        let mut first = line.0;
        while first > top && line.0 - first < MAX_WRAPPED && wraps(first - 1) {
            first -= 1;
        }
        let mut out = WholeLine { first, last: first, text: String::new(), cells: Vec::new() };
        loop {
            for col in 0..=last.0 {
                let cell = &grid[GridPoint::new(Line(out.last), Column(col))];
                if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    out.text.push(cell.c);
                    out.cells.push((out.last, col));
                }
            }
            if out.last >= bottom || out.last - first >= 2 * MAX_WRAPPED || !wraps(out.last) {
                break;
            }
            out.last += 1;
        }
        let text = out.text.trim_end().len();
        out.text.truncate(text);
        out.cells.truncate(out.text.chars().count());
        out
    }

    /// `whole_line` when the program printed it: the IDE's own lines are dim.
    fn printed_line(&self, line: Line) -> Option<WholeLine> {
        let line = self.whole_line(line);
        let (_, at) = line.text.chars().zip(&line.cells).find(|(c, _)| *c != ' ')?;
        let own = self.term.grid()[GridPoint::new(Line(at.0), Column(at.1))].flags.contains(Flags::DIM);
        (!own).then_some(line)
    }

    fn rules(&self, cx: &App) -> Option<Arc<crate::plugins::console::Rules>> {
        let window = self.plugin_rules.as_ref()?;
        Some(crate::plugins::console::rules(window, cx)).filter(|r| !r.is_empty())
    }

    /// How plugins want the cells on screen to look, by grid line and column.
    pub fn plugin_looks(&self, cx: &App) -> HashMap<(i32, usize), Look> {
        let mut out = HashMap::new();
        let Some(rules) = self.rules(cx) else { return out };
        let offset = self.display_offset() as i32;
        let mut line = -offset;
        while line < self.term.screen_lines() as i32 - offset {
            if let Some(whole) = self.printed_line(Line(line)) {
                let chars: Vec<usize> = whole.text.char_indices().map(|(i, _)| i).collect();
                for (range, look) in rules.looks(&whole.text) {
                    let from = chars.partition_point(|i| *i < range.start);
                    let to = chars.partition_point(|i| *i < range.end);
                    out.extend(whole.cells[from..to].iter().map(|c| (*c, look)));
                }
                line = whole.last.max(line);
            }
            line += 1;
        }
        out
    }

    /// The link under `position`, as `hover` has it, and the link itself. A long one goes on over the rows the terminal
    /// wrapped it to.
    fn link_at(&self, position: Point<Pixels>, cx: &App) -> Option<(i32, usize, usize, Link)> {
        self.opened.as_ref()?;
        let (point, _) = self.cell_at(position);
        let rules = self.rules(cx);
        let line = if rules.is_some() { self.printed_line(point.line)? } else { self.whole_line(point.line) };
        let columns = self.term.columns();
        let at = |(l, c): (i32, usize)| (l - line.first) as usize * columns + c;
        let col = at((point.line.0, point.column.0));
        let row = line.first + self.display_offset() as i32;
        let mut found = rules.map_or_else(|| links::find_links(&line.text), |r| r.links(&line.text));
        let more = self.terminal_links(&line, &found);
        found.extend(more);
        if line.text == self.classes.0 {
            found.extend(self.classes.1.iter().cloned());
        }
        found.into_iter().find_map(|l| {
            let (s, e) = l.range();
            let last = *line.cells.get(e.checked_sub(1)?)?;
            // A wide character takes two cells: the second one is no part of the text.
            let wide = self.term.grid()[GridPoint::new(Line(last.0), Column(last.1))].flags.contains(Flags::WIDE_CHAR);
            let (s, e) = (at(*line.cells.get(s)?), at(last) + if wide { 2 } else { 1 });
            (s <= col && col < e).then_some((row, s, e, l))
        })
    }

    /// The link at a point of the window, for tests.
    #[doc(hidden)]
    pub fn link_shown_at(&self, position: Point<Pixels>, cx: &App) -> Option<Link> {
        self.link_at(position, cx).map(|(.., link)| link)
    }

    /// Every match of `query` (case-insensitive) in the scrollback, as (line, column) in reading order.
    fn matches(&self, query: &str) -> Vec<(i32, usize)> {
        self.matches_in(query, self.term.topmost_line().0..=self.term.bottommost_line().0)
    }

    fn matches_in(&self, query: &str, lines: std::ops::RangeInclusive<i32>) -> Vec<(i32, usize)> {
        let q: Vec<char> = query.to_lowercase().chars().collect();
        if q.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for line in lines {
            let lower: Vec<char> =
                self.line_text(Line(line)).chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect();
            out.extend((0..lower.len()).filter(|&c| lower.get(c..c + q.len()) == Some(&q[..])).map(|c| (line, c)));
        }
        out
    }

    fn selected_start(&self) -> Option<(i32, usize)> {
        let range = self.term.selection.as_ref()?.to_range(&self.term)?;
        Some((range.start.line.0, range.start.column.0))
    }

    /// Selects the next (or previous) match of `query` from the current selection and scrolls to it.
    pub fn find(&mut self, query: &str, forward: bool, cx: &mut Context<Self>) -> bool {
        self.find_counted(query, forward, cx).1 > 0
    }

    /// Like [`find`](Self::find), from one pass over the scrollback: the number (1-based, 0 when none) of the
    /// match now selected and the number of matches.
    pub fn find_counted(&mut self, query: &str, forward: bool, cx: &mut Context<Self>) -> (usize, usize) {
        self.found = query.to_owned();
        cx.notify();
        let hits = self.matches(query);
        if hits.is_empty() {
            return (0, 0);
        }
        let from = self.selected_start();
        let index = match (from, forward) {
            (None, true) => 0,
            (None, false) => hits.len() - 1,
            (Some(f), true) => hits.iter().position(|h| *h > f).unwrap_or(0),
            (Some(f), false) => hits.iter().rposition(|h| *h < f).unwrap_or(hits.len() - 1),
        };
        let (line, col) = hits[index];
        let mut selection = Selection::new(SelectionType::Simple, GridPoint::new(Line(line), Column(col)), Side::Left);
        selection
            .update(GridPoint::new(Line(line), Column(col + query.to_lowercase().chars().count() - 1)), Side::Right);
        self.term.selection = Some(selection);
        let visible = self.term.screen_lines() as i32;
        let offset = self.display_offset() as i32;
        if line + offset < 0 || line + offset >= visible {
            self.term.scroll_display(Scroll::Delta(-(line + offset) + visible / 2));
            self.follow = self.display_offset() == 0;
        }
        cx.notify();
        (index + 1, hits.len())
    }

    /// Which cells of the screen (row by row) lie in a match of the find bar's query; only the visible rows are scanned.
    pub fn found_cells(&self) -> Vec<bool> {
        let (columns, screen) = (self.term.columns(), self.term.screen_lines() as i32);
        let mut hit = vec![false; columns * screen as usize];
        if self.found.is_empty() {
            return hit;
        }
        let offset = self.display_offset() as i32;
        let len = self.found.to_lowercase().chars().count();
        for (line, col) in self.matches_in(&self.found, -offset..=screen - 1 - offset) {
            let row = (line + offset) as usize;
            let end = (col + len).min(columns);
            hit[row * columns + col..row * columns + end].fill(true);
        }
        hit
    }

    /// Stops tinting the matches of the find bar.
    pub fn end_find(&mut self, cx: &mut Context<Self>) {
        self.found = String::new();
        cx.notify();
    }

    /// The number (1-based, 0 when none is selected) of the selected match of `query` and the number of matches.
    pub fn find_status(&self, query: &str) -> (usize, usize) {
        let hits = self.matches(query);
        let at = self.selected_start().and_then(|f| hits.iter().position(|h| *h == f)).map_or(0, |i| i + 1);
        (at, hits.len())
    }

    fn palette(&self, index: usize, cx: &App) -> Rgb {
        match self.term.colors()[index] {
            Some(rgb) => rgb,
            None => {
                let c: Rgba = default_color(index, cx).into();
                Rgb { r: (c.r * 255.) as u8, g: (c.g * 255.) as u8, b: (c.b * 255.) as u8 }
            }
        }
    }

    fn hsla(&self, color: Color, cx: &App) -> Hsla {
        match color {
            Color::Spec(rgb) => from_rgb(rgb),
            Color::Named(name) => self.lookup(name as usize, cx),
            Color::Indexed(i) => self.lookup(i as usize, cx),
        }
    }

    fn lookup(&self, index: usize, cx: &App) -> Hsla {
        self.term.colors()[index].map_or_else(|| default_color(index, cx), from_rgb)
    }

    fn cell_at(&self, position: Point<Pixels>) -> (GridPoint, Side) {
        let local = position - self.bounds.origin;
        let (cols, rows) = self.size();
        let x = (local.x / self.cell.w).max(0.);
        let column = ((x as usize) + self.hscroll).min(cols as usize - 1);
        let row = ((local.y / self.cell.h).max(0.) as usize).min(rows as usize - 1);
        let side = if x.fract() < 0.5 { Side::Left } else { Side::Right };
        let line = Line(row as i32 - self.display_offset() as i32);
        (GridPoint::new(line, Column(column)), side)
    }

    fn report_mouse(&mut self, code: u8, press: bool, position: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let mode = *self.term.mode();
        if !self.prefs.mouse_reporting || !mode.intersects(TermMode::MOUSE_MODE) || !mode.contains(TermMode::SGR_MOUSE)
        {
            return false;
        }
        let (point, _) = self.cell_at(position);
        let row = point.line.0 + self.display_offset() as i32 + 1;
        let report = format!("\x1b[<{code};{};{row}{}", point.column.0 + 1, if press { 'M' } else { 'm' });
        (self.send)(report, cx);
        true
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let button = match event.button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            _ => 2,
        };
        if !event.modifiers.shift && self.report_mouse(button, true, event.position, cx) {
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        self.down_at = Some(event.position);
        let ty = match event.click_count {
            1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        let (point, side) = self.cell_at(event.position);
        self.term.selection = Some(Selection::new(ty, point, side));
        self.selecting = true;
        cx.notify();
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.opened.is_some() && event.pressed_button.is_none() {
            self.hover_classes(event.position, cx);
            self.hover_link(event.position, cx);
        }
        if !self.selecting || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let (point, side) = self.cell_at(event.position);
        if let Some(selection) = self.term.selection.as_mut() {
            selection.update(point, side);
        }
        cx.notify();
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let clicked = self.down_at.take().is_some_and(|d| (d - event.position).magnitude() < 4.);
        if self.selecting {
            self.selecting = false;
            if !clicked && self.prefs.copy_on_selection {
                self.copy(cx);
            }
            if clicked && let Some((.., link)) = self.link_at(event.position, cx) {
                self.term.selection = None;
                if let Some(opened) = self.opened.clone() {
                    opened(link, cx);
                }
                cx.notify();
            }
        } else if !event.modifiers.shift {
            let button = match event.button {
                MouseButton::Left => 0,
                MouseButton::Middle => 1,
                _ => 2,
            };
            self.report_mouse(button, false, event.position, cx);
        }
    }

    fn on_wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let sideways = event.delta.pixel_delta(self.cell.w).x / self.cell.w;
        if self.no_wrap && sideways.abs() >= 1. {
            self.hscroll = (self.hscroll as i32 - sideways as i32).clamp(0, self.max_hscroll() as i32) as usize;
            cx.notify();
            return;
        }
        self.scrolled += event.delta.pixel_delta(self.cell.h).y / self.cell.h;
        let lines = self.scrolled as i32;
        if lines == 0 {
            return;
        }
        self.scrolled -= lines as f32;
        let mode = *self.term.mode();
        if self.prefs.mouse_reporting && mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift {
            let code = if lines > 0 { 64 } else { 65 };
            for _ in 0..lines.abs() {
                self.report_mouse(code, true, event.position, cx);
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let key = if lines > 0 { "up" } else { "down" };
            let arrow = encode_key(key, None, &Modifiers::default(), mode.contains(TermMode::APP_CURSOR));
            (self.send)(arrow.unwrap_or_default().repeat(lines.unsigned_abs() as usize), cx);
        } else {
            self.term.scroll_display(Scroll::Delta(lines));
            self.follow = self.display_offset() == 0;
            cx.notify();
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let app_cursor = self.term.mode().contains(TermMode::APP_CURSOR);
        let key = &event.keystroke;
        let m = &key.modifiers;
        // Text comes from the input method (layouts, composition, dead keys, emoji, dictation), not from key codes.
        if (key.key == "space" || key.key.chars().count() == 1) && !m.control && !m.alt && !m.platform {
            return;
        }
        if let Some(text) = encode_key(&key.key, key.key_char.as_deref(), &key.modifiers, app_cursor) {
            self.write(text, cx);
            cx.stop_propagation();
        }
    }
}

impl Render for TermView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.release_pictures(Some(window), cx);
        let theme = cx.theme();
        let view = cx.entity();
        let (font, size) = self.prefs.font(theme);
        let font_id = window.text_system().resolve_font(&Font { family: font, ..Font::default() });
        let width = window.text_system().advance(font_id, size, 'm').map_or(size * 0.6, |s| s.width);
        let cell = Size2 { w: width, h: (size * 1.3 * self.prefs.line_height).round() };
        let focused = self.focus.is_focused(window);
        div()
            .id("terminal")
            .relative()
            .key_context("Terminal")
            .track_focus(&self.focus)
            .size_full()
            .overflow_hidden()
            .bg(crate::theme::code_background(cx))
            .on_key_down(cx.listener(|this, event, _, cx| this.on_key(event, cx)))
            .on_action(cx.listener(|this, _: &Tab, _, cx| this.write("\t".into(), cx)))
            .on_action(cx.listener(|this, _: &BackTab, _, cx| this.write("\x1b[Z".into(), cx)))
            .on_action(cx.listener(|this, _: &Interrupt, _, cx| this.write("\x03".into(), cx)))
            .on_action(cx.listener(|this, _: &input::Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &input::Paste, _, cx| this.paste(cx)))
            .on_mouse_down_out(cx.listener(|this, _, _, _| this.selecting = false))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e, window, cx| {
                    window.focus(&this.focus, cx);
                    this.on_mouse_down(e, cx)
                }),
            )
            .on_mouse_down(MouseButton::Right, cx.listener(|this, e, _, cx| this.on_mouse_down(e, cx)))
            .on_mouse_move(cx.listener(|this, e, _, cx| this.on_mouse_move(e, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, e, _, cx| this.on_mouse_up(e, cx)))
            .on_scroll(cx.listener(|this, e, _, cx| this.on_wheel(e, cx)))
            .when_some(self.hover.as_ref().and_then(|h| h.3.clone()), |d, tip| d.tooltip(crate::theme::tooltip(tip)))
            .child(
                canvas(
                    {
                        let view = view.clone();
                        move |bounds, _, cx| {
                            let cols = ((bounds.size.width / cell.w) as u16).max(2);
                            let rows = ((bounds.size.height / cell.h) as u16).max(1);
                            view.update(cx, |this, cx| this.set_grid(cols, rows, cell, bounds, cx));
                        }
                    },
                    move |bounds, _, window, cx| view.update(cx, |this, cx| this.paint(bounds, focused, window, cx)),
                )
                .size_full(),
            )
            .children(self.pictures.iter().filter_map(|p| {
                let row = p.row + self.display_offset() as i32;
                if row + p.rows as i32 <= 0 || row >= self.size().1 as i32 {
                    return None;
                }
                let image = p.image.borrow().clone()?;
                Some(
                    img(image)
                        .absolute()
                        .left(cell.w * (p.col as f32 - self.hscroll as f32))
                        .top(cell.h * row as f32)
                        .w(cell.w * p.cols as f32)
                        .h(cell.h * p.rows as f32)
                        .object_fit(ObjectFit::Contain),
                )
            }))
    }
}

impl TermView {
    fn paint(&self, bounds: Bounds<Pixels>, focused: bool, window: &mut Window, cx: &mut Context<Self>) {
        window.handle_input(&self.focus, ElementInputHandler::new(bounds, cx.entity()), cx);
        let theme = cx.theme();
        let (family, size) = self.prefs.font(theme);
        let (background, foreground) = (crate::theme::code_background(cx), theme.foreground);
        let selection_bg = theme.selection;
        let content = self.term.renderable_content();
        let offset = content.display_offset as i32;
        let cursor = (content.cursor.shape != CursorShape::Hidden).then_some(content.cursor.point);
        let block = content.cursor.shape == CursorShape::Block && self.prefs.cursor == CursorShape::Block;
        let (cw, ch) = (self.cell.w, self.cell.h);
        let origin = |row: i32, col: usize| bounds.origin + point(cw * col as f32, ch * row as f32);

        let (columns, hit) = (self.term.columns(), self.found_cells());
        let looks = self.plugin_looks(cx);
        let mut backgrounds: Vec<(i32, usize, usize, Hsla)> = Vec::new();
        let mut run = Run::default();
        for indexed in content.display_iter {
            let cell = indexed.cell;
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let (row, col) = (indexed.point.line.0 + offset, indexed.point.column.0);
            if row < 0 || row >= self.term.screen_lines() as i32 || col < self.hscroll {
                continue;
            }
            let col = col - self.hscroll;
            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            let (mut fg, mut bg) = (self.hsla(cell.fg, cx), self.hsla(cell.bg, cx));
            let bold_named = matches!(cell.fg, Color::Named(n) if n as usize <= 7) && cell.flags.contains(Flags::BOLD);
            if bold_named && let Color::Named(n) = cell.fg {
                fg = self.hsla(Color::Named(n.to_bright()), cx);
            }
            let look = looks.get(&(indexed.point.line.0, indexed.point.column.0)).copied().unwrap_or_default();
            if let Some(color) = look.fg {
                fg = self.hsla(Color::Named(color), cx);
            }
            if let Some(color) = look.bg {
                bg = self.hsla(Color::Named(color), cx);
            }
            if cell.flags.contains(Flags::DIM) || look.dim {
                fg = fg.opacity(0.66);
            }
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            let selected = content.selection.is_some_and(|s| s.contains(indexed.point));
            let at_cursor = cursor == Some(indexed.point);
            let found = hit[row as usize * columns + indexed.point.column.0];
            if selected {
                bg = selection_bg;
            } else if found {
                bg = selection_bg.opacity(0.4);
            }
            if at_cursor && focused && block {
                (fg, bg) = (background, foreground);
            }
            if bg != background || selected || found || at_cursor {
                let width = if wide { 2 } else { 1 };
                match backgrounds.last_mut() {
                    Some((r, c, w, color)) if *r == row && *c + *w == col && *color == bg => *w += width,
                    _ => backgrounds.push((row, col, width, bg)),
                }
            }
            if cell.flags.contains(Flags::HIDDEN) {
                continue;
            }
            let style = Style {
                fg,
                bold: cell.flags.intersects(Flags::BOLD) || look.bold,
                italic: cell.flags.contains(Flags::ITALIC) || look.italic,
                underline: cell.flags.intersects(Flags::ALL_UNDERLINES) || look.underline,
                strike: cell.flags.contains(Flags::STRIKEOUT) || look.strike,
            };
            if wide || !cell.c.is_ascii() && cell.c.is_whitespace() {
                run.flush();
                if wide && cell.c != ' ' {
                    run.done.push((row, col, cell.c.to_string(), style, true));
                }
                continue;
            }
            if run.style != Some(style) || run.row != row || run.next != col {
                run.flush();
                run.start(row, col, style);
            }
            if cell.c == ' ' && run.text.is_empty() {
                run.skip();
            } else {
                run.push(cell.c);
            }
        }
        run.flush();

        // Painted after the text pass collected them, but the text is drawn over them: quads first.
        for (row, col, width, color) in backgrounds {
            let rect = Bounds { origin: origin(row, col), size: size_of(cw * width as f32, ch) };
            window.paint_quad(fill(rect, color));
        }
        run.paint_all(origin, (&family, size, ch, cw), window, cx);
        if let &Some((row, start, end, _)) = &self.hover {
            let columns = self.term.columns();
            for part in start / columns..end.div_ceil(columns) {
                let row = row + part as i32;
                let from = start.max(part * columns) - part * columns;
                let to = end.min((part + 1) * columns) - part * columns;
                let (s, e) = (from.max(self.hscroll) - self.hscroll, to.saturating_sub(self.hscroll));
                if e > s && (0..self.term.screen_lines() as i32).contains(&row) {
                    let at = origin(row, s) + point(px(0.), ch - px(1.));
                    let line = Bounds { origin: at, size: size_of(cw * (e - s) as f32, px(1.)) };
                    window.paint_quad(fill(line, foreground));
                }
            }
        }

        if let Some(cursor) = cursor {
            let row = cursor.line.0 + offset;
            if row >= 0 && row < self.term.screen_lines() as i32 {
                let at = origin(row, cursor.column.0);
                // The program's own choice (DECSCUSR) wins over the setting; Block is the terminal default.
                let shape = match content.cursor.shape {
                    _ if !focused => CursorShape::HollowBlock,
                    CursorShape::Block => self.prefs.cursor,
                    shape => shape,
                };
                let rect = match shape {
                    CursorShape::Beam => Some(Bounds { origin: at, size: size_of(px(2.), ch) }),
                    CursorShape::Underline => {
                        Some(Bounds { origin: at + point(px(0.), ch - px(2.)), size: size_of(cw, px(2.)) })
                    }
                    CursorShape::HollowBlock => {
                        window.paint_quad(outline(
                            Bounds { origin: at, size: size_of(cw, ch) },
                            foreground,
                            BorderStyle::Solid,
                        ));
                        None
                    }
                    _ => None,
                };
                if let Some(rect) = rect {
                    window.paint_quad(fill(rect, foreground));
                }
                if let Some(marked) = &self.marked {
                    let style = Style { fg: foreground, bold: false, italic: false, underline: true, strike: false };
                    let mut shown = Run::default();
                    let mut col = cursor.column.0;
                    for c in marked.chars() {
                        let wide = unicode_width::UnicodeWidthChar::width(c) == Some(2);
                        let width = if wide { 2 } else { 1 };
                        window.paint_quad(fill(
                            Bounds { origin: origin(row, col), size: size_of(cw * width as f32, ch) },
                            background,
                        ));
                        shown.done.push((row, col, c.to_string(), style, wide));
                        col += width;
                    }
                    shown.paint_all(origin, (&family, size, ch, cw), window, cx);
                }
            }
        }
    }
}

impl EntityInputHandler for TermView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|m| 0..m.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.write(text.replace("\r\n", "\r").replace('\n', "\r"), cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = Some(text.to_owned()).filter(|t| !t.is_empty());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        element: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let cursor = self.term.grid().cursor.point;
        let origin = element.origin + point(self.cell.w * cursor.column.0 as f32, self.cell.h * cursor.line.0 as f32);
        Some(Bounds { origin, size: size_of(self.cell.w, self.cell.h) })
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(0)
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: Hsla,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

/// A stretch of narrow cells in one style on one row, shaped as one line. Finished runs are kept
/// so the caller can draw them after the cell backgrounds.
#[derive(Default)]
struct Run {
    style: Option<Style>,
    row: i32,
    col: usize,
    next: usize,
    text: String,
    done: Vec<(i32, usize, String, Style, bool)>,
}

impl Run {
    fn start(&mut self, row: i32, col: usize, style: Style) {
        (self.style, self.row, self.col, self.next) = (Some(style), row, col, col);
    }

    fn skip(&mut self) {
        self.col += 1;
        self.next += 1;
    }

    fn push(&mut self, c: char) {
        self.text.push(c);
        self.next += 1;
    }

    fn flush(&mut self) {
        if let Some(style) = self.style.take()
            && !self.text.trim_end().is_empty()
        {
            self.done.push((self.row, self.col, self.text.trim_end().to_owned(), style, false));
        }
        self.text.clear();
    }

    fn paint_all(
        &mut self,
        origin: impl Fn(i32, usize) -> Point<Pixels>,
        font: (&SharedString, Pixels, Pixels, Pixels),
        window: &mut Window,
        cx: &mut App,
    ) {
        let (family, size, line_height, cell_width) = font;
        let features = crate::theme::code_features(false);
        for (row, col, text, style, wide) in std::mem::take(&mut self.done) {
            let font = Font {
                family: family.clone(),
                weight: if style.bold { FontWeight::BOLD } else { FontWeight::NORMAL },
                style: if style.italic { FontStyle::Italic } else { FontStyle::Normal },
                features: features.clone(),
                ..Font::default()
            };
            let run = TextRun {
                len: text.len(),
                font,
                color: style.fg,
                background_color: None,
                underline: style.underline.then(|| UnderlineStyle { thickness: px(1.), color: None, wavy: false }),
                strikethrough: style.strike.then(|| StrikethroughStyle { thickness: px(1.), color: None }),
            };
            // A forced advance keeps columns aligned whatever font a character falls back to.
            let advance = if wide { cell_width * 2. } else { cell_width };
            let line = window.text_system().shape_line(text.into(), size, &[run], Some(advance));
            line.paint(origin(row, col), line_height, TextAlign::Left, None, window, cx).ok();
        }
    }
}

fn size_of(w: Pixels, h: Pixels) -> Size<Pixels> {
    Size { width: w, height: h }
}

fn from_rgb(c: Rgb) -> Hsla {
    gpui_kit::rgb(u32::from(c.r) << 16 | u32::from(c.g) << 8 | u32::from(c.b)).into()
}

const ANSI: [u32; 16] = [
    0x000000, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5, 0x666666, 0xf14c4c, 0x23d18b,
    0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xffffff,
];

/// The palette for indices the program has not overridden: 0-15 ANSI, 16-231 cube, 232-255 greys,
/// then foreground, background, cursor and the dim variants.
pub(crate) fn default_color(index: usize, cx: &App) -> Hsla {
    let theme = cx.theme();
    match index {
        0..=15 => gpui_kit::rgb(ANSI[index]).into(),
        16..=231 => {
            let i = index as u32 - 16;
            let level = |n: u32| if n == 0 { 0 } else { 55 + n * 40 };
            gpui_kit::rgb(level(i / 36) << 16 | level(i / 6 % 6) << 8 | level(i % 6)).into()
        }
        232..=255 => {
            let v = 8 + (index as u32 - 232) * 10;
            gpui_kit::rgb(v << 16 | v << 8 | v).into()
        }
        257 => crate::theme::code_background(cx),
        259..=266 => default_color(index - 259, cx).opacity(0.66),
        268 => theme.foreground.opacity(0.66),
        _ => theme.foreground,
    }
}

/// What a key sends to the program, or `None` when the key is not the terminal's (cmd-* stays
/// with the app, plain text arrives as `key_char`).
pub fn encode_key(key: &str, key_char: Option<&str>, m: &Modifiers, app_cursor: bool) -> Option<String> {
    if m.platform {
        return None;
    }
    let level = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.control);
    let arrow = |c: char| match (level, app_cursor) {
        (1, true) => format!("\x1bO{c}"),
        (1, false) => format!("\x1b[{c}"),
        _ => format!("\x1b[1;{level}{c}"),
    };
    let tilde = |n: u8| if level == 1 { format!("\x1b[{n}~") } else { format!("\x1b[{n};{level}~") };
    let function = |n: u8| match n {
        1..=4 => {
            let c = ['P', 'Q', 'R', 'S'][n as usize - 1];
            if level == 1 { format!("\x1bO{c}") } else { format!("\x1b[1;{level}{c}") }
        }
        _ => tilde([15, 17, 18, 19, 20, 21, 23, 24][n as usize - 5]),
    };
    let text = match key {
        "enter" => "\r".into(),
        "escape" => "\x1b".into(),
        "tab" if m.shift => "\x1b[Z".into(),
        "tab" => "\t".into(),
        "backspace" if m.alt => "\x1b\x7f".into(),
        "backspace" if m.control => "\x08".into(),
        "backspace" => "\x7f".into(),
        "up" => arrow('A'),
        "down" => arrow('B'),
        "right" => arrow('C'),
        "left" => arrow('D'),
        "home" => arrow('H'),
        "end" => arrow('F'),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "delete" => tilde(3),
        "insert" => tilde(2),
        "space" if m.control => "\0".into(),
        "space" if m.alt => "\x1b ".into(),
        "space" => " ".into(),
        f if f.starts_with('f') && f[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) => {
            function(f[1..].parse().ok()?)
        }
        k if k.chars().count() == 1 => {
            let c = k.chars().next()?;
            if m.control && c.is_ascii() {
                let code = match c.to_ascii_lowercase() {
                    'a'..='z' => c.to_ascii_lowercase() as u8 - b'a' + 1,
                    '@' | '2' => 0,
                    '[' | '3' => 0x1b,
                    '\\' | '4' => 0x1c,
                    ']' | '5' => 0x1d,
                    '^' | '6' => 0x1e,
                    '_' | '/' | '7' => 0x1f,
                    '?' | '8' => 0x7f,
                    _ => return None,
                };
                let ctrl = char::from(code).to_string();
                return Some(if m.alt { format!("\x1b{ctrl}") } else { ctrl });
            }
            if m.alt {
                let base = if m.shift { c.to_uppercase().to_string() } else { c.to_string() };
                return Some(format!("\x1b{base}"));
            }
            key_char.unwrap_or(k).to_owned()
        }
        _ => key_char?.to_owned(),
    };
    Some(text)
}

struct Tab_ {
    view: Entity<TermView>,
    id: Rc<StdCell<Option<TerminalId>>>,
    sink: Sink,
    serial: usize,
    title: String,
    custom: Option<String>,
    exit: Option<Option<i32>>,
    group: u32,
    /// The key, the operation and the host of a terminal a plugin opened.
    plugin: Option<(String, String, Arc<ide_host::plugins::PluginHost>)>,
}

/// The tab groups the tool window is split into: a group, or groups side by side (`horizontal`) or stacked.
#[derive(Clone, Debug, PartialEq)]
enum Layout {
    Group(u32),
    Split { horizontal: bool, children: Vec<Layout> },
}

impl Layout {
    fn groups(&self, out: &mut Vec<u32>) {
        match self {
            Layout::Group(g) => out.push(*g),
            Layout::Split { children, .. } => children.iter().for_each(|c| c.groups(out)),
        }
    }

    /// Puts `new` beside `anchor`, joining the split it is in when that runs the same way.
    fn split(&mut self, anchor: u32, new: u32, horizontal: bool, before: bool) -> bool {
        match self {
            Layout::Group(g) => {
                if *g != anchor {
                    return false;
                }
                let children = if before {
                    vec![Layout::Group(new), Layout::Group(anchor)]
                } else {
                    vec![Layout::Group(anchor), Layout::Group(new)]
                };
                *self = Layout::Split { horizontal, children };
                true
            }
            Layout::Split { horizontal: h, children } => {
                if *h == horizontal
                    && let Some(i) = children.iter().position(|c| *c == Layout::Group(anchor))
                {
                    children.insert(if before { i } else { i + 1 }, Layout::Group(new));
                    return true;
                }
                children.iter_mut().any(|c| c.split(anchor, new, horizontal, before))
            }
        }
    }

    fn remove(&mut self, group: u32) {
        if let Layout::Split { children, .. } = self {
            children.retain(|c| *c != Layout::Group(group));
            children.iter_mut().for_each(|c| c.remove(group));
            if let Layout::Split { horizontal, children } = self {
                *children = std::mem::take(children)
                    .into_iter()
                    .flat_map(|c| match c {
                        Layout::Split { horizontal: h, children: inner } if h == *horizontal => inner,
                        c => vec![c],
                    })
                    .collect();
            }
        }
        if let Layout::Split { children, .. } = self
            && children.len() == 1
        {
            *self = children.pop().unwrap();
        }
    }
}

#[derive(Clone, Copy)]
enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    fn horizontal(self) -> bool {
        matches!(self, Edge::Left | Edge::Right)
    }

    fn before(self) -> bool {
        matches!(self, Edge::Left | Edge::Top)
    }

    fn name(self) -> &'static str {
        match self {
            Edge::Left => "left",
            Edge::Right => "right",
            Edge::Top => "top",
            Edge::Bottom => "bottom",
        }
    }
}

#[derive(Clone)]
struct DraggedTerm(usize, String);

/// The index of the tab being dragged, set when the drag starts.
struct DragFrom(usize);

impl Global for DragFrom {}

impl Render for DraggedTerm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        div().px(px(8.)).py(px(3.)).rounded(metrics::TAB_RADIUS).bg(p.tab_selected).child(self.1.clone())
    }
}

/// The options of a new tab from Settings › Tools › Terminal: an explicit `shell` or `dir` of the tab
/// wins over the configured shell and start directory (relative to the project `root`).
pub fn tab_options(
    settings: &ide_core::workflow_settings::TerminalSettings,
    root: &Path,
    shell: Option<String>,
    dir: Option<PathBuf>,
    cols: u16,
    rows: u16,
) -> TerminalOptions {
    let configured = settings.shell_path.trim();
    let start = settings.start_directory.trim();
    let cwd = dir.unwrap_or_else(|| if start.is_empty() { root.to_path_buf() } else { root.join(start) });
    TerminalOptions {
        cwd: cwd.into(),
        shell: shell.or_else(|| (!configured.is_empty()).then(|| configured.to_owned())),
        args: Vec::new(),
        env: settings.env.clone(),
        cols,
        rows,
        shell_integration: settings.shell_integration,
    }
}

/// "zsh", or "bash (/opt/homebrew/bin/bash)" when several shells share a name.
pub fn shell_labels(paths: &[String]) -> Vec<String> {
    let name = |p: &str| {
        let n = p.rsplit(['/', '\\']).next().unwrap_or(p);
        n.strip_suffix(".exe").or_else(|| n.strip_suffix(".EXE")).unwrap_or(n).to_owned()
    };
    paths
        .iter()
        .map(|p| {
            if paths.iter().filter(|q| name(q) == name(p)).count() > 1 { format!("{} ({p})", name(p)) } else { name(p) }
        })
        .collect()
}

pub struct TermPanel {
    workspace: WeakEntity<Workspace>,
    backend: Backend,
    tabs: Vec<Tab_>,
    active: usize,
    layout: Layout,
    /// The serial of the selected tab of each group.
    selected: HashMap<u32, usize>,
    group_seq: u32,
    /// The group the next new tab opens in, set by a split.
    next_group: Option<u32>,
    /// What the next tab types into its shell once it runs.
    next_input: Option<String>,
    root: Option<PathBuf>,
    count: usize,
    early: Vec<(TerminalId, Option<i32>)>,
    window: Rc<StdCell<Option<AnyWindowHandle>>>,
    rename: Option<(usize, Entity<input::InputState>, Subscription, Point<Pixels>)>,
    shells: Vec<String>,
    shell_menu: Option<(Point<Pixels>, u32)>,
    tab_menu: Option<(usize, Point<Pixels>)>,
    find: Option<(Entity<FindBar>, Subscription)>,
    _events: Subscription,
}

impl TermPanel {
    pub fn new(workspace: WeakEntity<Workspace>, backend: Backend, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| match event {
            BackendEvent::Ide(IdeEvent::TerminalExited { terminal, code }) => this.exited(*terminal, *code, cx),
            BackendEvent::Ide(IdeEvent::SettingsChanged { .. }) => {
                let prefs = this.prefs();
                for tab in &this.tabs {
                    tab.view.update(cx, |v, cx| v.set_prefs(prefs.clone(), cx));
                }
            }
            _ => {}
        });
        Self {
            workspace,
            backend,
            tabs: Vec::new(),
            active: 0,
            layout: Layout::Group(0),
            selected: HashMap::new(),
            group_seq: 0,
            next_group: None,
            next_input: None,
            root: None,
            count: 0,
            early: Vec::new(),
            window: Rc::new(StdCell::new(None)),
            rename: None,
            shells: Vec::new(),
            shell_menu: None,
            tab_menu: None,
            find: None,
            _events: events,
        }
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn active_view(&self) -> Option<&Entity<TermView>> {
        self.tabs.get(self.active).map(|t| &t.view)
    }

    pub fn find_bar(&self) -> Option<&Entity<FindBar>> {
        self.find.as_ref().map(|(bar, _)| bar)
    }

    /// Opens the find bar over the active terminal, or puts the cursor back in it.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_view().cloned() else { return };
        if let Some((bar, _)) = self.find.as_ref().filter(|(bar, _)| bar.read(cx).view_id() == view.entity_id()) {
            bar.update(cx, |b, cx| b.focus(window, cx));
        } else {
            if let Some((old, _)) = self.find.take() {
                old.update(cx, |b, cx| b.release(cx));
            }
            let bar = cx.new(|cx| FindBar::new(view, window, cx));
            let sub = cx.subscribe(&bar, |this, _, _: &Closed, cx| {
                this.find = None;
                cx.notify();
            });
            self.find = Some((bar, sub));
        }
        cx.notify();
    }

    pub fn tab_title(&self, tab: usize) -> Option<&str> {
        self.tabs.get(tab).map(|t| t.custom.as_deref().unwrap_or(&t.title))
    }

    pub fn active_tab(&self) -> usize {
        self.active
    }

    pub fn shells(&self) -> &[String] {
        &self.shells
    }

    /// An empty name returns the tab to its own title.
    pub fn rename_tab(&mut self, tab: usize, name: &str, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.get_mut(tab) {
            let name = name.trim();
            t.custom = (!name.is_empty()).then(|| name.to_owned());
            cx.notify();
        }
    }

    fn begin_rename(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self.tab_title(tab).map(str::to_owned) else { return };
        let state = cx.new(|cx| input::InputState::new(window, cx).default_value(current));
        let sub = cx.subscribe_in(&state, window, move |this, _, event: &input::InputEvent, window, cx| match event {
            input::InputEvent::PressEnter { .. } => this.end_rename(true, window, cx),
            input::InputEvent::Blur => this.end_rename(false, window, cx),
            _ => {}
        });
        state.update(cx, |s, cx| {
            s.focus(window, cx);
            s.select_all(window, cx)
        });
        self.rename = Some((tab, state, sub, window.mouse_position()));
        cx.notify();
    }

    fn end_rename(&mut self, apply: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((tab, state, ..)) = self.rename.take() else { return };
        if apply {
            let name = state.read(cx).value().to_string();
            self.rename_tab(tab, &name, cx);
        }
        if let Some(view) = self.active_view() {
            window.focus(&view.focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn groups(&self) -> Vec<u32> {
        let mut out = Vec::new();
        self.layout.groups(&mut out);
        out
    }

    pub fn group_count(&self) -> usize {
        self.groups().len()
    }

    pub fn tab_group(&self, tab: usize) -> Option<u32> {
        self.tabs.get(tab).map(|t| t.group)
    }

    /// The indices of the tabs of `group`, in strip order.
    pub fn group_tabs(&self, group: u32) -> Vec<usize> {
        (0..self.tabs.len()).filter(|i| self.tabs[*i].group == group).collect()
    }

    fn select(&mut self, index: usize) {
        if let Some(t) = self.tabs.get(index) {
            self.selected.insert(t.group, t.serial);
            self.active = index;
        }
    }

    /// Selects and focuses the tab of the active split `step` places after the shown one, wrapping; `false` with
    /// fewer than two tabs there.
    pub fn cycle_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let tabs = self.group_tabs(self.active_group());
        let Some(at) = tabs.iter().position(|i| *i == self.active).filter(|_| tabs.len() > 1) else { return false };
        self.select(tabs[(at as isize + step).rem_euclid(tabs.len() as isize) as usize]);
        if let Some(view) = self.active_view() {
            window.focus(&view.focus_handle(cx), cx);
        }
        cx.notify();
        true
    }

    fn active_group(&self) -> u32 {
        self.tabs.get(self.active).map(|t| t.group).unwrap_or_else(|| self.groups()[0])
    }

    /// `group` lost the tab `serial` that was at strip position `pos`: it selects a neighbour or, left empty, leaves the split.
    fn left_group(&mut self, group: u32, serial: usize, pos: usize) {
        let rest = self.group_tabs(group);
        if rest.is_empty() {
            self.selected.remove(&group);
            if self.groups().len() > 1 {
                self.layout.remove(group);
            }
        } else if self.selected.get(&group) == Some(&serial) {
            self.selected.insert(group, self.tabs[rest[pos.min(rest.len() - 1)]].serial);
        }
    }

    /// Makes the selected tab of `group` the active one, so the next new tab opens there.
    fn activate_group(&mut self, group: u32) {
        if let Some(i) = self.selected.get(&group).and_then(|s| self.tabs.iter().position(|t| t.serial == *s)) {
            self.active = i;
        }
    }

    /// Makes the selected tab of the group beside `group` (or of `group`) the active one.
    fn activate_near(&mut self, group: u32, before: &[u32]) {
        let at = before.iter().position(|g| *g == group).unwrap_or(0);
        let order = std::iter::once(group)
            .chain(before[..at].iter().rev().copied())
            .chain(before[(at + 1).min(before.len())..].iter().copied());
        for g in order {
            if let Some(i) = self.selected.get(&g).and_then(|s| self.tabs.iter().position(|t| t.serial == *s)) {
                self.active = i;
                return;
            }
        }
        self.active = 0;
    }

    pub fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return;
        }
        if self.tabs[from].group != self.tabs[to].group {
            return self.move_to_group(from, self.tabs[to].group, Some(to), cx);
        }
        let active_serial = self.tabs.get(self.active).map(|t| t.serial);
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = self.tabs.iter().position(|t| Some(t.serial) == active_serial).unwrap_or(0);
        cx.notify();
    }

    /// Moves tab `from` to `group`, before the tab `before` or at the end of the strip; its shell keeps running.
    pub fn move_to_group(&mut self, from: usize, group: u32, before: Option<usize>, cx: &mut Context<Self>) {
        if from >= self.tabs.len() || !self.groups().contains(&group) {
            return;
        }
        let pos = self.group_tabs(self.tabs[from].group).iter().position(|i| *i == from).unwrap_or(0);
        let mut tab = self.tabs.remove(from);
        let (src, serial) = (tab.group, tab.serial);
        tab.group = group;
        let at = match before {
            Some(b) => (if from < b { b - 1 } else { b }).min(self.tabs.len()),
            None => self.tabs.iter().rposition(|t| t.group == group).map_or(self.tabs.len(), |i| i + 1),
        };
        self.tabs.insert(at, tab);
        self.select(at);
        if src != group {
            self.left_group(src, serial, pos);
        }
        cx.notify();
    }

    /// Moves tab `from` into a new group beside `anchor`; its shell keeps running.
    pub fn move_to_new_group(
        &mut self,
        from: usize,
        anchor: u32,
        horizontal: bool,
        before: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(from) else { return };
        if !self.groups().contains(&anchor) || (tab.group == anchor && self.group_tabs(anchor).len() < 2) {
            return;
        }
        let pos = self.group_tabs(tab.group).iter().position(|i| *i == from).unwrap_or(0);
        self.group_seq += 1;
        let group = self.group_seq;
        if !self.layout.split(anchor, group, horizontal, before) {
            return;
        }
        let mut tab = self.tabs.remove(from);
        let (src, serial) = (tab.group, tab.serial);
        tab.group = group;
        self.tabs.push(tab);
        self.select(self.tabs.len() - 1);
        self.left_group(src, serial, pos);
        cx.notify();
    }

    /// Split Right / Split Down: a new tab in a new group beside the group of `tab`; `carry` moves `tab` there instead.
    pub fn split_tab(
        &mut self,
        tab: usize,
        horizontal: bool,
        carry: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(anchor) = self.tab_group(tab) else { return };
        if carry {
            return self.move_to_new_group(tab, anchor, horizontal, false, cx);
        }
        self.group_seq += 1;
        let group = self.group_seq;
        if !self.layout.split(anchor, group, horizontal, false) {
            return;
        }
        self.next_group = Some(group);
        self.new_tab(None, window, cx);
        self.next_group = None;
        if self.group_tabs(group).is_empty() {
            self.layout.remove(group);
        }
    }

    /// Opens the menu of installed shells at `at`; the list is read once.
    pub fn open_tab_menu(&mut self, tab: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.tab_menu = Some((tab, at));
        cx.notify();
    }

    fn run_tab_menu(&mut self, tab: usize, command: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.tab_menu = None;
        match command {
            0 => self.begin_rename(tab, window, cx),
            1 => self.close_tab(tab, cx),
            2 => (0..self.tabs.len()).rev().for_each(|i| self.close_tab(i, cx)),
            3 => (0..self.tabs.len()).rev().filter(|i| *i != tab).for_each(|i| self.close_tab(i, cx)),
            4 | 5 => self.split_tab(tab, command == 4, false, window, cx),
            8 => self.copy_working_directory(tab, cx),
            _ => self.split_tab(tab, command == 6, true, window, cx),
        }
        cx.notify();
    }

    /// Copies the directory the shell of `tab` last reported; without shell integration, the one it started in.
    fn copy_working_directory(&mut self, tab: usize, cx: &mut Context<Self>) {
        let Some(id) = self.terminal_id(tab) else { return };
        let asked = self.backend.call(cx, |host, w| async move { Ok(ops::term::term_list(&host, &w).await) });
        cx.spawn(async move |_, cx| {
            let Ok(sessions) = asked.await else { return };
            if let Some(session) = sessions.into_iter().find(|s| s.id == id && !s.cwd.is_empty()) {
                cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(session.cwd)));
            }
        })
        .detach();
    }

    pub fn open_shell_menu(&mut self, at: Point<Pixels>, group: u32, cx: &mut Context<Self>) {
        self.shell_menu = Some((at, group));
        if self.shells.is_empty() {
            let found = cx.background_spawn(async { ops::term::term_available_shells() });
            cx.spawn(async move |this, cx| {
                let shells = found.await;
                this.update(cx, |this, cx| {
                    this.shells = shells;
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    pub fn exit_code(&self, tab: usize) -> Option<Option<i32>> {
        self.tabs.get(tab).and_then(|t| t.exit)
    }

    pub fn terminal_id(&self, tab: usize) -> Option<TerminalId> {
        self.tabs.get(tab).and_then(|t| t.id.get())
    }

    /// The view options of the effective terminal settings.
    fn prefs(&self) -> Prefs {
        Prefs::of(&self.backend.effective().terminal)
    }

    /// The options the views of the tabs run with.
    pub fn view_prefs(&self, cx: &App) -> Vec<Prefs> {
        self.tabs.iter().map(|t| t.view.read(cx).prefs.clone()).collect()
    }

    /// The connection to the project's machine is back: the shells that still run there continue in their tabs.
    /// None runs on a restarted server, where their ids may name others.
    pub fn reconnected(&mut self, restarted: bool, cx: &mut Context<Self>) {
        if restarted {
            let open: Vec<_> = self.tabs.iter().filter(|t| t.exit.is_none()).filter_map(|t| t.id.get()).collect();
            return open.into_iter().for_each(|id| self.exited(id, None, cx));
        }
        for tab in self.tabs.iter().filter(|t| t.exit.is_none()) {
            let Some(id) = tab.id.get() else { continue };
            let (cols, rows) = tab.view.read(cx).size();
            let (sink, view) = (tab.sink.clone(), tab.view.clone());
            let (held, ready) = std::sync::mpsc::channel::<String>();
            // What the shell writes before its earlier output is shown waits for it.
            let live = std::sync::Arc::new(std::sync::Mutex::new(Some(held)));
            let gate = live.clone();
            let task = self.backend.call(cx, move |host, w| async move {
                let output = Channel::new(move |chunk: String| match &*gate.lock().unwrap() {
                    Some(held) => held.send(chunk).unwrap_or_default(),
                    None => sink.send(chunk),
                });
                ops::term::term_attach(&host, &w, id, cols, rows, output).await
            });
            let sink = tab.sink.clone();
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| match result {
                    Ok(attached) => {
                        view.update(cx, |v, cx| v.reset(cx));
                        sink.try_send(attached.buffered);
                        let mut gate = live.lock().unwrap();
                        ready.try_iter().for_each(|chunk| sink.try_send(chunk));
                        *gate = None;
                    }
                    Err(_) => this.exited(id, None, cx),
                })
                .ok();
            })
            .detach();
        }
    }

    fn exited(&mut self, id: TerminalId, code: Option<i32>, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id.get() == Some(id)) else {
            self.early.push((id, code));
            return;
        };
        tab.exit = Some(code);
        let text = match code {
            Some(code) => format!("\r\n[Process exited with code {code}]\r\n"),
            None => "\r\n[Process exited]\r\n".into(),
        };
        tab.sink.try_send(text);
        cx.notify();
    }

    /// A tab with a shell in the project root; `shell` is honoured only in a trusted project.
    pub fn new_tab(&mut self, shell: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.new_tab_in(shell, None, window, cx);
    }

    /// A tab whose shell starts in `dir` (the project root when `None`).
    pub fn new_tab_in(
        &mut self,
        shell: Option<String>,
        dir: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten() else {
            return;
        };
        let backend = self.backend.clone();
        let spawn: Spawn = Box::new(move |cols, rows, sink, cx| {
            backend.call(cx, move |host, w| async move {
                // The host drops the shell and the project environment of an untrusted project.
                let settings = crate::backend::effective_settings(&host, &w).terminal;
                let options = tab_options(&settings, &root, shell, dir, cols, rows);
                let channel = Channel::new(move |chunk: String| sink.send(chunk));
                ops::term::term_spawn(&host, &w, options, channel).await
            })
        });
        self.open_tab(None, spawn, window, cx);
    }

    /// A tab whose shell starts in `dir` and gets `lines` typed, each with Return.
    pub fn run_lines(&mut self, lines: &[String], dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_project(cx);
        self.next_input = Some(lines.iter().map(|l| format!("{l}\r")).collect());
        self.new_tab_in(None, Some(dir), window, cx);
        self.next_input = None;
    }

    /// A tab running `program` with `args` instead of a shell, titled `title`.
    pub fn command_tab(
        &mut self,
        title: String,
        program: String,
        args: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.follow_project(cx);
        let Some(root) = self.root.clone() else { return };
        let backend = self.backend.clone();
        let spawn: Spawn = Box::new(move |cols, rows, sink, cx| {
            backend.call_trusted(cx, move |host, w| async move {
                let settings = crate::backend::effective_settings(&host, &w).terminal;
                let mut options = tab_options(&settings, &root, Some(program), Some(root.clone()), cols, rows);
                (options.args, options.shell_integration) = (args, false);
                let channel = Channel::new(move |chunk: String| sink.send(chunk));
                ops::term::term_spawn(&host, &w, options, channel).await
            })
        });
        self.open_tab(Some(title), spawn, window, cx);
    }

    /// A tab with the login shell of SSH configuration `id`, in the remote folder `dir` or its start directory.
    pub fn ssh_tab(
        &mut self,
        id: String,
        title: String,
        dir: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.follow_project(cx);
        let backend = self.backend.clone();
        let spawn: Spawn = Box::new(move |cols, rows, sink, cx| {
            backend.call_trusted(cx, move |host, w| async move {
                let output = std::sync::Arc::new(move |chunk: String| sink.send(chunk));
                ops::term::spawn_ssh(&host, &w, &id, dir.as_deref(), cols, rows, output).await
            })
        });
        self.open_tab(Some(title), spawn, window, cx);
    }

    /// A tab running agent `id`'s sign-in (`agent_login_spawn`), titled after its `name`.
    pub fn sign_in_tab(&mut self, id: String, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        // The panel catches up with the project when it first draws, closing its tabs: catch up first, so this one stays.
        self.sync_project(window, cx);
        let backend = self.backend.clone();
        let spawn: Spawn = Box::new(move |cols, rows, sink, cx| {
            backend.call(cx, move |host, w| async move {
                // Its exit comes as the usual `TerminalExited`.
                let channel = Channel::new(move |event: ide_agent::AgentLoginEvent| {
                    if let ide_agent::AgentLoginEvent::Output { data } = event {
                        sink.send(data);
                    }
                });
                ops::agent::agent_login_spawn(&host, &w, id, cols, rows, channel).await
            })
        });
        self.open_tab(Some(format!("Sign In: {name}")), spawn, window, cx);
    }

    /// A tab whose process `spawn` starts, at the view's size, with its output going to the view; `title` names it for
    /// good, otherwise it is "Terminal n" until the process names it.
    fn open_tab(&mut self, title: Option<String>, spawn: Spawn, window: &mut Window, cx: &mut Context<Self>) {
        let group = self.next_group.take().unwrap_or_else(|| self.active_group());
        let typed = self.next_input.take();
        self.count += 1;
        let default_title = format!("Terminal {}", self.count);
        let prefs = self.prefs();
        let id = Rc::new(StdCell::new(None::<TerminalId>));
        let (sink, feed) = pipe();
        let backend = self.backend.clone();
        let (workspace, link_backend, handle, cwd) =
            (self.workspace.clone(), self.backend.clone(), self.window.clone(), None::<PathBuf>);
        let root = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
        let (files_backend, files_base) = (self.backend.clone(), root.unwrap_or_default());
        let view = cx.new(|cx| {
            let (send_id, resize_id) = (id.clone(), id.clone());
            let resize_backend = backend.clone();
            let input = Serial::new(backend.clone(), cx, |host, _, (id, text): (TerminalId, String)| async move {
                ops::term::term_write(&host, id, text)
            });
            let mut view = TermView::new(
                Box::new(move |text, _| {
                    if let Some(id) = send_id.get() {
                        input.push((id, text));
                    }
                }),
                Box::new(move |cols, rows, cx| {
                    if let Some(id) = resize_id.get() {
                        resize_backend
                            .call(cx, move |host, _| async move { ops::term::term_resize(&host, id, cols, rows) })
                            .detach();
                    }
                }),
                false,
                cx,
            );
            view.apply_prefs(prefs);
            view.attach(feed, cx);
            view.check_files(Rc::new(move |path| files_backend.is_file(&links::join_path(&files_base, path))));
            view.on_link(Rc::new(move |link, cx| {
                crate::run::open_link(link, &workspace, handle.get(), &link_backend, cwd.clone(), cx)
            }));
            view
        });
        window.focus(&view.focus_handle(cx), cx);
        let (cols, rows) = view.read(cx).size();
        let spawned = spawn(cols, rows, sink.clone(), cx);
        let serial = self.count;
        self.tabs.push(Tab_ {
            view: view.clone(),
            id: id.clone(),
            sink: sink.clone(),
            serial: self.count,
            title: default_title,
            custom: title,
            exit: None,
            group,
            plugin: None,
        });
        self.select(self.tabs.len() - 1);
        cx.spawn(async move |this, cx| {
            let result = spawned.await;
            this.update(cx, |this, cx| match result {
                Ok(info) => {
                    id.set(Some(info.id));
                    if let Some(text) = typed {
                        view.update(cx, |v, cx| v.write(text, cx));
                    }
                    if let Some(i) = this.early.iter().position(|(t, _)| *t == info.id) {
                        let (terminal, code) = this.early.remove(i);
                        this.exited(terminal, code, cx);
                    }
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id.get() == Some(info.id)) {
                        tab.title = if info.title.is_empty() { tab.title.clone() } else { info.title };
                    }
                    let (cols, rows) = view.read(cx).size();
                    this.backend
                        .call(cx, move |host, _| async move { ops::term::term_resize(&host, info.id, cols, rows) })
                        .detach();
                    cx.notify();
                }
                Err(e) => {
                    sink.try_send(format!("Cannot start the terminal: {}\r\n", e.message));
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.serial == serial) {
                        tab.exit = Some(None);
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The tab of a plugin's terminal `key`, running what `operation` was approved for; it is brought to the front
    /// while its process runs.
    pub(crate) fn plugin_tab(
        &mut self,
        plugins: Arc<ide_host::plugins::PluginHost>,
        operation: String,
        key: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_project(window, cx);
        let same = |t: &Tab_| t.plugin.as_ref().is_some_and(|(k, _, _)| *k == key);
        if let Some(i) = self.tabs.iter().position(|t| same(t) && t.exit.is_none()) {
            self.select(i);
            return cx.notify();
        }
        if let Some(i) = self.tabs.iter().position(same) {
            self.close_tab(i, cx);
        }
        let backend = self.backend.clone();
        let (host, op) = (plugins.clone(), operation.clone());
        let spawn: Spawn = Box::new(move |cols, rows, sink, cx| {
            backend.call_trusted(cx, move |ide, w| async move {
                let channel = Channel::new(move |text: String| sink.send(text));
                ide_host::plugins::commands::plugin_terminal_session_spawn(&ide, &host, &w, op, cols, rows, channel)
                    .await
            })
        });
        self.open_tab(Some(title), spawn, window, cx);
        if let Some(tab) = self.tabs.last_mut() {
            tab.plugin = Some((key, operation, plugins));
        }
    }

    pub fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        let pos = self.group_tabs(self.tabs[index].group).iter().position(|i| *i == index).unwrap_or(0);
        let active_serial = self.tabs.get(self.active).map(|t| t.serial);
        let groups_before = self.groups();
        let tab = self.tabs.remove(index);
        if let Some((_, operation, plugins)) = tab.plugin {
            let window = self.backend.window.clone();
            cx.background_spawn(async move { plugins.close_terminal_session(&window, &operation).ok() }).detach();
        }
        if let Some(id) = tab.id.get() {
            self.backend.call(cx, move |host, _| async move { ops::term::term_kill(&host, id) }).detach();
        }
        self.left_group(tab.group, tab.serial, pos);
        if active_serial == Some(tab.serial) {
            self.activate_near(tab.group, &groups_before);
        } else {
            self.active = self.tabs.iter().position(|t| Some(t.serial) == active_serial).unwrap_or(0);
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        cx.notify();
    }

    /// Restarts the tabs when the window has another project, with a first shell in it.
    fn sync_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.follow_project(cx) && self.root.is_some() {
            self.new_tab(None, window, cx);
        }
    }

    /// Closes the tabs of another project; whether the project changed.
    fn follow_project(&mut self, cx: &mut Context<Self>) -> bool {
        let root = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
        if root == self.root {
            return false;
        }
        self.root = root;
        while !self.tabs.is_empty() {
            self.close_tab(0, cx);
        }
        true
    }
}

impl TermPanel {
    fn layout_view(&self, layout: &Layout, cx: &mut Context<Self>) -> AnyElement {
        match layout {
            Layout::Group(g) => self.group_view(*g, cx),
            Layout::Split { horizontal, children } => {
                let theme = cx.theme();
                let border = theme.border;
                div()
                    .size_full()
                    .flex()
                    .when(*horizontal, |d| d.flex_row())
                    .when(!*horizontal, |d| d.flex_col())
                    .children(children.iter().enumerate().map(|(i, c)| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .when(i > 0 && *horizontal, |d| d.border_l_1().border_color(border))
                            .when(i > 0 && !*horizontal, |d| d.border_t_1().border_color(border))
                            .child(self.layout_view(c, cx))
                    }))
                    .into_any_element()
            }
        }
    }

    fn group_view(&self, g: u32, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let theme = cx.theme();
        let first = self.groups().first() == Some(&g);
        let tabs = self.tabs.iter().enumerate().filter(|(_, t)| t.group == g).map(|(i, tab)| {
            let dead = tab.exit.is_some();
            let selected = self.selected.get(&g) == Some(&tab.serial);
            let name = tab.custom.clone().unwrap_or_else(|| tab.title.clone());
            let ghost = DraggedTerm(i, name.clone());
            div()
                .id(("term-tab", i))
                .debug_selector(move || format!("term-tab-{i}"))
                .flex_none()
                .h(px(22.))
                .px(px(6.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .rounded(metrics::TAB_RADIUS)
                .cursor_pointer()
                .when(selected, |d| d.bg(p.tab_selected))
                .when(!selected, |d| d.hover(|d| d.bg(p.tab_hover)))
                .when(dead, |d| d.font_family(theme::UI_ITALIC_FONT).italic().text_color(p.fg_muted))
                .on_drag(ghost, |d, _, _, cx| {
                    cx.set_global(DragFrom(d.0));
                    cx.new(|_| d.clone())
                })
                .on_drop(cx.listener(move |this, d: &DraggedTerm, _, cx| this.move_tab(d.0, i, cx)))
                .child(icons::icon("toolwindow-terminal", px(14.), cx))
                .child(name)
                .child(
                    div()
                        .id(("term-close", i))
                        .debug_selector(move || format!("term-close-{i}"))
                        .size(px(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(metrics::control_radius())
                        .hover(|d| d.bg(p.toolbar_hover))
                        .child(icons::icon("close", px(12.), cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.close_tab(i, cx)
                        })),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, e: &MouseDownEvent, _, cx| this.open_tab_menu(i, e.position, cx)),
                )
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    if e.click_count() >= 2 {
                        this.begin_rename(i, window, cx);
                        return;
                    }
                    this.select(i);
                    if let Some(view) = this.active_view() {
                        window.focus(&view.focus_handle(cx), cx);
                    }
                    cx.notify();
                }))
        });
        let view =
            self.selected.get(&g).and_then(|s| self.tabs.iter().find(|t| t.serial == *s)).map(|t| t.view.clone());
        let find = self
            .find
            .as_ref()
            .map(|(bar, _)| bar.clone())
            .filter(|bar| view.as_ref().is_some_and(|v| bar.read(cx).view_id() == v.entity_id()));
        let own_single = cx.try_global::<DragFrom>().is_some_and(|f| self.tab_group(f.0) == Some(g))
            && self.group_tabs(g).len() == 1;
        let dragging = cx.has_active_drag() && !own_single;
        let edge = |e: Edge, cx: &mut Context<Self>| {
            let (horizontal, before) = (e.horizontal(), e.before());
            let name = e.name();
            div()
                .id(format!("term-edge-{g}-{name}"))
                .debug_selector(move || format!("term-edge-{g}-{name}"))
                .absolute()
                .when(matches!(e, Edge::Left | Edge::Right), |d| d.top_0().bottom_0().w(relative(0.25)))
                .when(matches!(e, Edge::Top | Edge::Bottom), |d| {
                    d.left(relative(0.25)).right(relative(0.25)).h(relative(0.25))
                })
                .when(matches!(e, Edge::Left), |d| d.left_0())
                .when(matches!(e, Edge::Right), |d| d.right_0())
                .when(matches!(e, Edge::Top), |d| d.top_0())
                .when(matches!(e, Edge::Bottom), |d| d.bottom_0())
                .drag_over::<DraggedTerm>(|d, _, _, cx| d.bg(theme::palette(cx).hover))
                .on_drop(cx.listener(move |this, d: &DraggedTerm, _, cx| {
                    this.move_to_new_group(d.0, g, horizontal, before, cx)
                }))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(("term-strip", g as usize))
                    .debug_selector(move || format!("term-strip-{g}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .on_drop(cx.listener(move |this, d: &DraggedTerm, _, cx| this.move_to_group(d.0, g, None, cx)))
                    .children(tabs)
                    .child(
                        div()
                            .id(("term-new", g as usize))
                            .debug_selector(move || if first { "term-new".into() } else { format!("term-new-{g}") })
                            .size(px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(metrics::control_radius())
                            .cursor_pointer()
                            .hover(|d| d.bg(p.toolbar_hover))
                            .child(icons::icon("plus", metrics::ICON, cx))
                            .tooltip(theme::tooltip("New Tab".to_owned()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.activate_group(g);
                                this.new_tab(None, window, cx)
                            })),
                    )
                    .child(
                        div()
                            .id(("term-shells", g as usize))
                            .debug_selector(
                                move || if first { "term-shells".into() } else { format!("term-shells-{g}") },
                            )
                            .size(px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(metrics::control_radius())
                            .cursor_pointer()
                            .hover(|d| d.bg(p.toolbar_hover))
                            .child(icons::icon("chevron-down", metrics::ICON, cx))
                            .tooltip(theme::tooltip("New Predefined Session".to_owned()))
                            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                                let at = e.position();
                                this.open_shell_menu(point(at.x, at.y + px(12.)), g, cx)
                            })),
                    ),
            )
            .children(find)
            .child(
                div()
                    .id(("term-body", g as usize))
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .p_1()
                    .debug_selector(move || format!("term-body-{g}"))
                    .on_drop(cx.listener(move |this, d: &DraggedTerm, _, cx| {
                        if this.tab_group(d.0) != Some(g) {
                            this.move_to_group(d.0, g, None, cx)
                        }
                    }))
                    .when_some(view, |d, view| d.child(view))
                    .when(dragging, |d| {
                        d.child(edge(Edge::Top, cx))
                            .child(edge(Edge::Bottom, cx))
                            .child(edge(Edge::Left, cx))
                            .child(edge(Edge::Right, cx))
                    }),
            )
            .into_any_element()
    }
}

impl Render for TermPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Links always target the project editor, including while the PTY is detached.
        self.window.set(Workspace::window_of(&self.workspace, cx).or(Some(window.window_handle())));
        self.sync_project(window, cx);
        let rename = self.rename.as_ref().map(|(_, state, _, at)| {
            deferred(anchored().position(*at).snap_to_window_with_margin(px(8.)).child(
                div().w(px(220.)).child(ctxpop::frame(vec![input::Input::new(state).small().into_any_element()], cx)),
            ))
            .with_priority(2)
        });
        let shell_menu = self.shell_menu.map(|(at, group)| {
            let mut rows: Vec<ctxpop::Row> =
                shell_labels(&self.shells).into_iter().enumerate().map(|(i, l)| ctxpop::Row::data(i, l)).collect();
            if rows.is_empty() {
                rows.push(ctxpop::Row::item(usize::MAX, "No shells found").when(false));
            }
            let (pick, close) = (cx.entity().downgrade(), cx.entity().downgrade());
            ctxpop::menu(
                "term-shell",
                at,
                &rows,
                move |id| {
                    let this = pick.clone();
                    Box::new(move |_, window, cx| {
                        this.update(cx, |this, cx| {
                            this.shell_menu = None;
                            if let Some(shell) = this.shells.get(id).cloned() {
                                this.activate_group(group);
                                this.new_tab(Some(shell), window, cx);
                            }
                            cx.notify();
                        })
                        .ok();
                    })
                },
                move |_, cx| {
                    close
                        .update(cx, |this, cx| {
                            this.shell_menu = None;
                            cx.notify();
                        })
                        .ok();
                },
                cx,
            )
            .into_any_element()
        });
        let tab_menu = self.tab_menu.map(|(tab, at)| {
            let carry = self.tabs.get(tab).is_some_and(|t| self.group_tabs(t.group).len() > 1);
            let rows = vec![
                ctxpop::Row::item(0, "Rename Session\u{2026}"),
                ctxpop::Row::item(8, "Copy Working Directory")
                    .when(self.terminal_id(tab).is_some() && self.exit_code(tab).is_none()),
                ctxpop::Row::Sep,
                ctxpop::Row::item(1, "Close Tab"),
                ctxpop::Row::item(2, "Close All Tabs"),
                ctxpop::Row::item(3, "Close Other Tabs").when(self.tabs.len() > 1),
                ctxpop::Row::Sep,
                ctxpop::Row::item(4, "Split Right"),
                ctxpop::Row::item(6, "Split and Move Right").when(carry),
                ctxpop::Row::item(5, "Split Down"),
                ctxpop::Row::item(7, "Split and Move Down").when(carry),
            ];
            let (pick, close) = (cx.entity().downgrade(), cx.entity().downgrade());
            ctxpop::menu(
                "term-tab-menu",
                at,
                &rows,
                move |id| {
                    let this = pick.clone();
                    Box::new(move |_, window, cx| {
                        this.update(cx, |this, cx| this.run_tab_menu(tab, id, window, cx)).ok();
                    })
                },
                move |_, cx| {
                    close
                        .update(cx, |this, cx| {
                            this.tab_menu = None;
                            cx.notify();
                        })
                        .ok();
                },
                cx,
            )
            .into_any_element()
        });
        div()
            .size_full()
            .relative()
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &NewTab, window, cx| this.new_tab(None, window, cx)))
            .child(self.layout_view(&self.layout, cx))
            .children(rename)
            .children(shell_menu)
            .children(tab_menu)
    }
}

#[cfg(test)]
mod layout_tests {
    use super::Layout;

    #[test]
    fn splits_join_a_split_that_runs_the_same_way_and_collapse_when_emptied() {
        let mut l = Layout::Group(0);
        assert!(l.split(0, 1, true, false));
        assert!(l.split(1, 2, true, false));
        assert!(l.split(0, 3, false, true));
        let mut all = Vec::new();
        l.groups(&mut all);
        assert_eq!(all, [3, 0, 1, 2]);
        l.remove(3);
        assert_eq!(
            l,
            Layout::Split { horizontal: true, children: vec![Layout::Group(0), Layout::Group(1), Layout::Group(2)] }
        );
        l.remove(1);
        l.remove(2);
        assert_eq!(l, Layout::Group(0));
    }
}

#[cfg(test)]
mod layout_merge_tests {
    use super::Layout;

    #[test]
    fn a_branch_that_collapses_joins_a_parent_running_the_same_way() {
        let mut l = Layout::Group(0);
        l.split(0, 1, true, false);
        l.split(1, 2, false, false);
        l.split(2, 3, true, false);
        l.remove(1);
        l.remove(2);
        assert_eq!(l, Layout::Split { horizontal: true, children: vec![Layout::Group(0), Layout::Group(3)] });
    }
}

#[cfg(test)]
mod tests {
    use super::{Prefs, SCROLLBACK, tab_options};
    use gpui_kit::SharedString;

    #[test]
    fn the_terminal_font_applies_only_without_the_editor_font_and_the_scrollback_is_capped() {
        let defaults = TerminalSettings::default();
        let prefs = Prefs::of(&defaults);
        assert_eq!((prefs.font.clone(), prefs.line_height, prefs.scrollback), (None, 1., SCROLLBACK));
        let own = TerminalSettings {
            use_editor_font: false,
            font_family: "Fira Code".into(),
            font_size: 15.,
            line_height: 1.4,
            scrollback_lines: u32::MAX,
            ..defaults
        };
        let prefs = Prefs::of(&own);
        assert_eq!(prefs.font, Some((SharedString::from("Fira Code"), 15.)));
        assert_eq!(prefs.line_height, 1.4);
        assert_eq!(prefs.scrollback, super::MAX_SCROLLBACK as usize);
        let editor_font = TerminalSettings { use_editor_font: true, ..own };
        assert_eq!(Prefs::of(&editor_font).line_height, 1., "the line height goes with the font setting");
    }
    use ide_core::workflow_settings::TerminalSettings;
    use std::path::{Path, PathBuf};

    #[test]
    fn a_new_tab_takes_the_configured_shell_directory_and_environment_unless_the_tab_names_its_own() {
        let settings = TerminalSettings {
            shell_path: "/bin/bash".into(),
            shell_integration: true,
            start_directory: "sub".into(),
            env: [("A".to_owned(), "1".to_owned())].into(),
            ..Default::default()
        };
        let root = Path::new("/p");
        let options = tab_options(&settings, root, None, None, 80, 24);
        assert_eq!(options.shell.as_deref(), Some("/bin/bash"));
        assert!(options.shell_integration);
        assert_eq!(options.cwd.0, PathBuf::from("/p/sub"));
        assert_eq!(options.env.get("A").map(String::as_str), Some("1"));

        let options = tab_options(&settings, root, Some("/bin/zsh".into()), Some("/elsewhere".into()), 80, 24);
        assert_eq!(options.shell.as_deref(), Some("/bin/zsh"));
        assert_eq!(options.cwd.0, PathBuf::from("/elsewhere"));
        let plain = tab_options(&TerminalSettings::default(), root, None, None, 80, 24);
        assert_eq!((plain.shell, plain.cwd.0), (None, PathBuf::from("/p")));
        assert!(!plain.shell_integration);
    }
}
