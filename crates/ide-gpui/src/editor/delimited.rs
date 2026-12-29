//! CSV and TSV are alternate presentations of the same DocView. All grid
//! changes go through edit_atomic, the normal sync, undo and save path.
mod table;
use super::*;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Selectable as _;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::{Redo, Undo};
use table::Table;

type Parsed = Rc<Result<Table, &'static str>>;

#[derive(Default)]
pub(super) struct State {
    data: bool,
    header: bool,
    row: usize,
    col: usize,
    page: usize,
    /// The table of the text at (edit count, length): a frame does not parse the document again.
    parsed: Option<((u64, usize), Parsed)>,
    scroll: ScrollHandle,
    /// The grid's own: the editor that has the text's focus is not drawn in the Data view.
    focus: Option<FocusHandle>,
}

fn separator(path: &Path) -> Option<char> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "csv" => Some(','),
        "tsv" => Some('\t'),
        _ => None,
    }
}

fn pref(path: &Path) -> String {
    format!("delimited-view-{:x}", recovery::hash(&path.to_string_lossy()))
}

impl State {
    pub fn load(path: &Path, dir: &Path) -> Self {
        let data = separator(path).is_some() && crate::session::ui_load(dir, &pref(path)).unwrap_or(false);
        let header = separator(path).is_some()
            && crate::session::ui_load(dir, &format!("{}-header", pref(path))).unwrap_or(false);
        Self { data, header, ..Default::default() }
    }
}

#[derive(Clone)]
struct Drag {
    doc: EntityId,
    from: usize,
}

impl Render for Drag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().p_2().bg(theme::palette(cx).popup).child(format!("Column {}", self.from + 1))
    }
}

const PAGE: usize = 100;
const ROW: f32 = 28.;
const CELL: f32 = 148.;
const NUMBER: f32 = 52.;

/// The part of `0..count` items of `size` px, after a `lead` px, that is visible from `scrolled` over `viewport` px.
fn visible(scrolled: f32, viewport: f32, lead: f32, size: f32, count: usize) -> std::ops::Range<usize> {
    let first = ((scrolled - lead) / size).floor().max(0.) as usize;
    let last = ((scrolled + viewport - lead) / size).ceil().max(0.) as usize + 1;
    first.min(count)..last.min(count)
}

actions!(delimited, [ToggleHeader]);
impl DocView {
    pub(super) fn toggle_header(&mut self, cx: &mut Context<Self>) {
        if separator(&self.path).is_none() {
            return;
        }
        let state = &mut self.delimited;
        state.header = !state.header;
        state.row = 0;
        state.page = 0;
        state.scroll.set_offset(point(px(0.), px(0.)));
        crate::session::ui_store(&self.backend.dirs.data, &format!("{}-header", pref(&self.path)), &state.header);
        cx.notify();
    }

    fn table(&mut self, sep: char, cx: &App) -> Parsed {
        let version = (self.edit_count(), self.state.read(cx).text().len());
        match &self.delimited.parsed {
            Some((v, table)) if *v == version => table.clone(),
            _ => {
                let table = Rc::new(Table::parse(&self.text(cx), sep));
                self.delimited.parsed = Some((version, table.clone()));
                table
            }
        }
    }

    pub(super) fn grid_focus(&self) -> Option<FocusHandle> {
        self.delimited.focus.clone()
    }

    fn grid_history(&mut self, undo: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.read_only {
            self.state.update(cx, |s, cx| s.replay_history_step(undo, window, cx));
        }
    }

    fn change_grid(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Table, usize, usize),
    ) {
        if self.read_only {
            return;
        }
        let Some(sep) = separator(&self.path) else { return };
        let before = self.text(cx);
        let Ok(mut grid) = Table::parse(&before, sep) else { return };
        let (r, c) =
            ((self.delimited.row + usize::from(self.delimited.header)).min(grid.rows.len() - 1), self.delimited.col);
        if c >= grid.rows[0].len() {
            return;
        }
        edit(&mut grid, r, c);
        let after = grid.text();
        if before != after {
            self.replace_text(0..before.len(), after, window, cx);
        }
        cx.notify();
    }

    fn edit_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let Some(sep) = separator(&self.path) else { return };
        let before = self.text(cx);
        let Ok(grid) = Table::parse(&before, sep) else { return };
        let (r, c) = (self.delimited.row + usize::from(self.delimited.header), self.delimited.col);
        if r >= grid.rows.len() || c >= grid.rows[0].len() {
            return;
        }
        let view = cx.entity();
        let prompt = Prompt {
            title: "Edit cell".into(),
            body: format!("Row {}, column {}", self.delimited.row + 1, c + 1),
            input: None,
            choices: vec![
                Choice::new("Apply", move |text, window, cx| {
                    view.update(cx, |this, cx| {
                        if this.text(cx) != before {
                            return this.say(Level::Warning, "The file changed. Edit the cell again.".into(), cx);
                        }
                        if let Some(value) = text {
                            this.change_grid(window, cx, |grid, _, _| grid.set(r, c, value));
                        }
                    })
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask_message(prompt, &grid.value(r, c), window, cx));
    }

    pub(super) fn delimited_views(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<AnyElement>, Option<AnyElement>) {
        let Some(sep) = separator(&self.path) else { return (None, None) };
        let p = *theme::palette(cx);
        let focus = self.delimited.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        let mut bar =
            div().id("delimited-toolbar").flex().items_center().gap_1().px_2().py_1().overflow_x_scroll().flex_none();
        for (label, data) in [("Text", false), ("Data", true)] {
            bar = bar.child(
                Button::new(label)
                    .debug_selector(move || format!("delimited-{label}"))
                    .small()
                    .ghost()
                    .label(label)
                    .selected(self.delimited.data == data)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.delimited.data = data;
                        crate::session::ui_store(&this.backend.dirs.data, &pref(&this.path), &data);
                        this.request_focus(cx);
                    })),
            );
        }
        if !self.delimited.data {
            return (Some(bar.into_any_element()), None);
        }
        let parsed = self.table(sep, cx);
        let grid = match &*parsed {
            Ok(t) => t,
            Err(e) => {
                return (
                    Some(
                        bar.child(div().text_color(p.danger).child(format!("{e}. Edit the text to restore the grid.")))
                            .into_any_element(),
                    ),
                    None,
                );
            }
        };
        let offset_rows = usize::from(self.delimited.header);
        let nr = grid.rows.len() - offset_rows;
        bar = bar
            .child(
                Button::new("delimited-header")
                    .debug_selector(|| "delimited-header".into())
                    .small()
                    .ghost()
                    .label("First row as header")
                    .selected(self.delimited.header)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_header(cx))),
            )
            .child(div().text_color(p.fg_muted).child(format!("{nr} rows")));

        let nc = grid.rows[0].len();
        self.delimited.row = self.delimited.row.min(nr.saturating_sub(1));
        self.delimited.col = self.delimited.col.min(nc - 1);
        self.delimited.page = self.delimited.page.min(nr.saturating_sub(1) / PAGE);
        let start = self.delimited.page * PAGE;
        if !self.read_only {
            for action in ["Edit cell", "+ Row", "− Row", "+ Column", "− Column"] {
                bar = bar.child(
                    Button::new(action)
                        .small()
                        .ghost()
                        .label(action)
                        .disabled(action == "− Column" && nc == 1 || nr == 0 && matches!(action, "Edit cell" | "− Row"))
                        .on_click(cx.listener(move |this, _, window, cx| match action {
                            "Edit cell" => this.edit_field(window, cx),
                            "+ Row" => this.change_grid(window, cx, |t, r, _| t.insert(r)),
                            "− Row" => this.change_grid(window, cx, |t, r, _| t.delete(r)),
                            "+ Column" => this.change_grid(window, cx, |t, _, c| {
                                for row in &mut t.rows {
                                    row.insert(c + 1, String::new())
                                }
                            }),
                            _ => this.change_grid(window, cx, |t, _, c| t.delete_column(c)),
                        })),
                );
            }
        }
        if nr > PAGE {
            for (label, forward) in [("Previous", false), ("Next", true)] {
                bar = bar.child(
                    Button::new(label)
                        .small()
                        .label(label)
                        .disabled(if forward { start + PAGE >= nr } else { start == 0 })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.delimited.page =
                                if forward { this.delimited.page + 1 } else { this.delimited.page.saturating_sub(1) };
                            this.delimited.row = this.delimited.page * PAGE;
                            cx.notify();
                        })),
                );
            }
        }
        let cell = || {
            div().flex_none().w(px(CELL)).h(px(ROW)).px_2().border_r_1().border_b_1().border_color(p.border).truncate()
        };
        // Only the cells in view are built: the scroll area is never larger than the window.
        let scroll = self.delimited.scroll.clone();
        let (offset, mut viewport) = (scroll.offset(), scroll.bounds().size);
        if viewport.width <= px(0.) || viewport.height <= px(0.) {
            viewport = window.viewport_size();
        }
        let shown = nr.min(start + PAGE) - start;
        let cols = visible(-f32::from(offset.x), f32::from(viewport.width), NUMBER, CELL, nc);
        let lines = visible(-f32::from(offset.y), f32::from(viewport.height), ROW, ROW, shown);
        let skip = |n: usize| div().flex_none().w(px(CELL * n as f32));
        let doc = cx.entity().entity_id();
        let header =
            div().flex().flex_none().bg(p.tab_selected).child(cell().w(px(NUMBER))).child(skip(cols.start)).children(
                cols.clone().map(|c| {
                    cell()
                        .id(("data-column", c))
                        .debug_selector(move || format!("data-column-{c}"))
                        .child(if self.delimited.header && !grid.value(0, c).is_empty() {
                            grid.value(0, c).replace(['\r', '\n'], " ")
                        } else {
                            format!("Column {}", c + 1)
                        })
                        .drag_over::<Drag>(move |d, _, _, _| d.border_color(p.accent))
                        .on_drag(Drag { doc, from: c }, |d, _, _, cx| cx.new(|_| d.clone()))
                        .on_drop(cx.listener(move |this, d: &Drag, window, cx| {
                            if d.doc == doc && d.from != c {
                                this.change_grid(window, cx, |t, _, _| {
                                    if d.from < t.rows[0].len() && c < t.rows[0].len() {
                                        t.move_column(d.from, c)
                                    }
                                });
                                this.delimited.col = c;
                            }
                        }))
                }),
            );
        let mut rows = div()
            .w(px(NUMBER + CELL * nc as f32))
            .h(px(ROW * (shown + 1) as f32))
            .flex()
            .flex_col()
            .child(header)
            .child(div().flex_none().h(px(ROW * lines.start as f32)));
        for r in lines.start + start..lines.end + start {
            rows = rows.child(
                div()
                    .flex()
                    .flex_none()
                    .child(cell().w(px(NUMBER)).text_color(p.fg_muted).child((r + 1).to_string()))
                    .child(skip(cols.start))
                    .children(cols.clone().map(|c| {
                        cell()
                            .id(("data-cell", r * nc + c))
                            .debug_selector(move || format!("data-cell-{r}-{c}"))
                            .when((r, c) == (self.delimited.row, self.delimited.col), |d| d.bg(p.selected))
                            .child(grid.value(r + offset_rows, c).replace(['\r', '\n'], " ↵ "))
                            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                                this.delimited.row = r;
                                this.delimited.col = c;
                                if e.click_count() > 1 {
                                    this.edit_field(window, cx)
                                }
                                cx.notify();
                            }))
                    })),
            );
        }
        let view = div()
            .id("delimited-data")
            .debug_selector(|| "delimited-data".into())
            .key_context("DelimitedGrid")
            .track_focus(&focus)
            .on_action(cx.listener(|this, _: &Undo, window, cx| this.grid_history(true, window, cx)))
            .on_action(cx.listener(|this, _: &Redo, window, cx| this.grid_history(false, window, cx)))
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .track_scroll(&scroll)
            .child(rows);
        (Some(bar.into_any_element()), Some(view.into_any_element()))
    }
}
