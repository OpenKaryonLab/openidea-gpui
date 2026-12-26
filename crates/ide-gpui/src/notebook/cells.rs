//! Split Cell, Merge Cell Above / Below and running the cells above or from the selected one on, from the menu of a cell.

use super::*;
use crate::ctxpop::{self, Row};
use gpui_kit::component::input::default_context_menu;
use gpui_kit::component::native_menu::NativeMenu;

const ACTIONS: [&str; 5] =
    ["Split Cell", "Merge Cell Above", "Merge Cell Below", "Run Above Cells", "Run Cell and Below"];

fn action(at: usize) -> Box<dyn Action> {
    match at {
        0 => Box::new(SplitCell),
        1 => Box::new(MergeCellAbove),
        2 => Box::new(MergeCellBelow),
        3 => Box::new(RunAboveCells),
        _ => Box::new(RunCellAndBelow),
    }
}

/// The menu of a cell's editor: the usual entries, then the cell's.
pub(super) fn editor_menu(
    view: WeakEntity<NotebookView>,
    editor: Entity<EditorState>,
) -> impl Fn(NativeMenu, &mut Window, &mut App) -> NativeMenu + 'static {
    move |menu, _, cx| {
        let mut menu = default_context_menu(menu, editor.read(cx).context_menu_capabilities()).separator();
        let Some(view) = view.upgrade() else { return menu };
        let enabled = view.read(cx).cell_actions();
        for (i, label) in ACTIONS.into_iter().enumerate() {
            menu = menu.menu_with_disabled(crate::locale::text(label), !enabled[i], action(i));
        }
        menu
    }
}

impl NotebookView {
    /// The selected cell's place, when cells can be changed.
    fn place(&self) -> Option<usize> {
        let snapshot = self.snapshot.as_ref().filter(|_| !self.running)?;
        snapshot.cells.iter().position(|c| Some(&c.id) == self.selected.as_ref())
    }

    /// The neighbour the selected cell can be merged with: one of its type. Raw cells are left alone.
    fn neighbour(&self, below: bool) -> Option<(String, String)> {
        let at = self.place()?;
        let cells = &self.snapshot.as_ref()?.cells;
        let other = cells.get(if below { at + 1 } else { at.checked_sub(1)? })?;
        let cell = &cells[at];
        let same = other.cell_type == cell.cell_type && matches!(cell.cell_type.as_str(), "code" | "markdown");
        same.then(|| (cell.id.clone(), other.id.clone()))
    }

    /// Whether each of [`ACTIONS`] can be done.
    fn cell_actions(&self) -> [bool; 5] {
        let (above, from) = (self.code_cells(false), self.code_cells(true));
        let split = self.place().is_some();
        [split, self.neighbour(false).is_some(), self.neighbour(true).is_some(), !above.is_empty(), !from.is_empty()]
    }

    /// The code cells above the selected one, or from it on.
    fn code_cells(&self, from: bool) -> Vec<String> {
        let (Some(at), Some(snapshot)) = (self.place(), &self.snapshot) else { return Vec::new() };
        let cells = if from { &snapshot.cells[at..] } else { &snapshot.cells[..at] };
        cells.iter().filter(|c| c.cell_type == "code").map(|c| c.id.clone()).collect()
    }

    pub fn run_above(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run(self.code_cells(false), window, cx);
    }

    /// Runs the selected cell and those below it.
    pub fn run_below(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run(self.code_cells(true), window, cx);
    }

    /// The text of `cell` as typed, and the caret in it.
    fn typed(&self, cell: &str, cx: &App) -> Option<(String, usize)> {
        let editor = self.editors.get(cell)?.read(cx);
        Some((editor.value().to_string(), editor.cursor()))
    }

    /// The text before the caret becomes a new cell above; the cell keeps the rest and its outputs. As in Jupyter, the
    /// line breaks around the caret go: the cells' border replaces them.
    pub fn split_cell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((cell, (text, caret))) =
            self.place().and(self.selected.clone()).and_then(|c| self.typed(&c, cx).map(|t| (c, t)))
        else {
            return;
        };
        let (above, below) = text.split_at(caret);
        let edit = NotebookEdit::SplitCell {
            cell: cell.clone(),
            above: above.trim_end_matches('\n').to_owned(),
            below: below.trim_start_matches('\n').to_owned(),
        };
        self.reshape(edit, cell, 0, window, cx);
    }

    /// The selected cell takes the text of its neighbour, which goes. The caret stays where it was in the text.
    pub fn merge_cell(&mut self, below: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((cell, with)) = self.neighbour(below) else { return };
        let (Some((own, caret)), Some((other, _))) = (self.typed(&cell, cx), self.typed(&with, cx)) else { return };
        // A blank line, as Jupyter puts there: without it two Markdown paragraphs would run together.
        let gap = if own.is_empty() || other.is_empty() { "" } else { "\n\n" };
        let (source, caret) = if below {
            (format!("{own}{gap}{other}"), caret)
        } else {
            (format!("{other}{gap}{own}"), other.len() + gap.len() + caret)
        };
        self.truncated.remove(&cell);
        self.reshape(NotebookEdit::MergeCells { cell: cell.clone(), with, source }, cell, caret, window, cx);
    }

    /// Applies `edit`, then puts the caret at byte `caret` of `cell`.
    fn reshape(&mut self, edit: NotebookEdit, cell: String, caret: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.id().is_none() {
            return;
        }
        let done = self.enqueue(After::Edit(edit), cx);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Some(result)) = done.await else { return };
            this.update_in(cx, |this, window, cx| {
                if let Ok(snapshot) = result {
                    this.apply(snapshot, window, cx);
                    let at = this.editors.get(&cell).map(|e| {
                        let text = e.read(cx).text().clone();
                        lsp::pos_at(&text, caret.min(text.len()))
                    });
                    this.reveal(&cell, at, window, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn open_menu(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.menu = Some(at);
        cx.notify();
    }

    pub(super) fn cell_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.menu?;
        let enabled = self.cell_actions();
        let mut rows: Vec<Row> =
            ACTIONS.iter().enumerate().map(|(i, label)| Row::item(i, *label).when(enabled[i])).collect();
        rows.insert(3, Row::Sep);
        let (pick, close) = (cx.entity(), cx.entity());
        let menu = ctxpop::menu(
            "nb-menu",
            at,
            &rows,
            move |i| {
                let view = pick.clone();
                Box::new(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify();
                        match i {
                            0 => this.split_cell(window, cx),
                            1 | 2 => this.merge_cell(i == 2, window, cx),
                            3 => this.run_above(window, cx),
                            _ => this.run_below(window, cx),
                        }
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |this, cx| {
                    this.menu = None;
                    cx.notify()
                })
            },
            cx,
        );
        Some(menu.into_any_element())
    }
}
