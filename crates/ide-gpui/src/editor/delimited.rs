//! CSV and TSV are alternate presentations of the same DocView. All grid
//! changes go through edit_atomic, the normal sync, undo and save path.
mod table;
use super::*;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::ButtonVariants as _;
use table::Table;

#[derive(Default)]
pub(super) struct State {
    data: bool,
    row: usize,
    col: usize,
    page: usize,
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
        Self { data, ..Default::default() }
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

impl DocView {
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
        let (r, c) = (self.delimited.row, self.delimited.col);
        if r >= grid.rows.len() || c >= grid.rows[0].len() {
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
        let (r, c) = (self.delimited.row, self.delimited.col);
        if r >= grid.rows.len() || c >= grid.rows[0].len() {
            return;
        }
        let view = cx.entity();
        let prompt = Prompt {
            title: "Edit cell".into(),
            body: format!("Row {}, column {}", r + 1, c + 1),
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

    pub(super) fn delimited_views(&mut self, cx: &mut Context<Self>) -> (Option<AnyElement>, Option<AnyElement>) {
        let Some(sep) = separator(&self.path) else { return (None, None) };
        let p = *theme::palette(cx);
        let mut bar =
            div().id("delimited-toolbar").flex().items_center().gap_1().px_2().py_1().overflow_x_scroll().flex_none();
        for (label, data) in [("Text", false), ("Data", true)] {
            bar = bar.child(
                Button::new(label)
                    .debug_selector(move || format!("delimited-{label}"))
                    .small()
                    .label(label)
                    .when(self.delimited.data == data, |b| b.primary())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.delimited.data = data;
                        crate::session::ui_store(&this.backend.dirs.data, &pref(&this.path), &data);
                        if !data {
                            this.request_focus(cx);
                        }
                        cx.notify();
                    })),
            );
        }
        if !self.delimited.data {
            return (Some(bar.into_any_element()), None);
        }
        let grid = match Table::parse(&self.text(cx), sep) {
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
        let nr = grid.rows.len();
        let nc = grid.rows[0].len();
        self.delimited.row = self.delimited.row.min(nr - 1);
        self.delimited.col = self.delimited.col.min(nc - 1);
        self.delimited.page = self.delimited.page.min((nr - 1) / PAGE);
        let start = self.delimited.page * PAGE;
        if !self.read_only {
            for action in ["Edit cell", "+ Row", "− Row", "+ Column", "− Column"] {
                bar = bar.child(
                    Button::new(action)
                        .small()
                        .ghost()
                        .label(action)
                        .disabled(action == "− Column" && nc == 1)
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
            div().flex_none().w(px(148.)).h(px(28.)).px_2().border_r_1().border_b_1().border_color(p.border).truncate()
        };
        let doc = cx.entity().entity_id();
        let header = div().flex().flex_none().bg(p.tab_selected).child(cell().w(px(52.))).children((0..nc).map(|c| {
            cell()
                .id(("data-column", c))
                .debug_selector(move || format!("data-column-{c}"))
                .child(format!("Column {}", c + 1))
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
        }));
        let mut rows = div().w(px(52. + 148. * nc as f32)).flex().flex_col().child(header);
        for r in start..nr.min(start + PAGE) {
            rows = rows.child(
                div()
                    .flex()
                    .flex_none()
                    .child(cell().w(px(52.)).text_color(p.fg_muted).child((r + 1).to_string()))
                    .children((0..nc).map(|c| {
                        cell()
                            .id(("data-cell", r * nc + c))
                            .debug_selector(move || format!("data-cell-{r}-{c}"))
                            .when((r, c) == (self.delimited.row, self.delimited.col), |d| d.bg(p.selected))
                            .child(grid.value(r, c).replace(['\r', '\n'], " ↵ "))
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
        let view = div().id("delimited-data").flex_1().min_h_0().overflow_scroll().child(rows);
        (Some(bar.into_any_element()), Some(view.into_any_element()))
    }
}
