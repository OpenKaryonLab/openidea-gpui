//! Reformat File… (IDEA: Ctrl+Alt+Shift+L): asks what to reformat and what else to do with the file, then runs it.
//! Only VCS changed text, once chosen, is what Reformat Code formats too, until the dialog is told otherwise.

use crate::backend::Backend;
use crate::dialog;
use crate::editor::{
    DocView, SaveStep, apply_format, formatted_lines, formatted_message, is_script_language, save_step,
};
use crate::prompt::Level;
use crate::theme;
use crate::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;
use ide_core::{DocId, IdeResult, Pos, TextEdit};
use ide_host::{Host, ops};
use ide_lsp::types::FormatOptions;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

actions!(code, [ReformatFile]);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    Changes,
    Selection,
    File,
}

/// The last answers, kept between sessions in the UI state file under `reformat`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Choices {
    changed_text_only: bool,
    selection_only: bool,
    optimize_imports: bool,
    rearrange: bool,
}

impl Default for Choices {
    fn default() -> Self {
        Self { changed_text_only: false, selection_only: true, optimize_imports: false, rearrange: false }
    }
}

fn choices(backend: &Backend) -> Choices {
    crate::session::ui_load(&backend.dirs.data, "reformat").unwrap_or_default()
}

/// Whether Reformat Code formats only the changed text of a file under version control.
pub fn changed_text_only(backend: &Backend) -> bool {
    choices(backend).changed_text_only
}

/// Whether version control has the file, and whether its text differs from there.
pub async fn tracked(host: &Host, window: &str, doc: DocId, path: &Path) -> (bool, bool) {
    let base = ops::vcs::vcs_file_at(host, window, path.to_path_buf(), None).await;
    let (Ok(Some(base)), Ok(now)) = (base, ops::doc::doc_snapshot(host, window, doc).await) else {
        return (false, false);
    };
    let hunks = ops::vcs::vcs_diff_hunks(base, now.text.clone()).await;
    (true, hunks.iter().any(|h| h.lines > 0))
}

/// Where `pos` is once `edits`, all made to the same text, were applied before it.
fn moved(pos: Pos, edits: &[TextEdit]) -> Pos {
    let (mut line, mut col) = (pos.line as i64, pos.col as i64);
    for e in edits.iter().filter(|e| e.range.end <= pos) {
        let added = e.new_text.matches('\n').count() as i64;
        line += added - (e.range.end.line - e.range.start.line) as i64;
        if e.range.end.line == pos.line {
            let last = e.new_text.rsplit('\n').next().unwrap_or_default().encode_utf16().count() as i64;
            col += last + if added == 0 { e.range.start.col as i64 } else { 0 } - e.range.end.col as i64;
        }
    }
    Pos::new(line.max(0) as u32, col.max(0) as u32)
}

/// Runs `steps` one after the other, each on the text the last one left, then the formatter over `scope`.
#[allow(clippy::too_many_arguments)]
async fn run(
    host: &Host,
    window: &str,
    doc: DocId,
    path: PathBuf,
    scope: Scope,
    mut range: Option<ide_core::Range>,
    steps: Vec<SaveStep>,
    format: crate::indent::Indent,
    formats: bool,
) -> IdeResult<usize> {
    let mut lines = 0;
    for step in steps {
        let version = ops::doc::doc_snapshot(host, window, doc).await?.version;
        let edits = save_step(host, window, doc, step, format).await?.edits;
        if edits.is_empty() {
            continue;
        }
        range = range.map(|r| ide_core::Range::new(moved(r.start, &edits), moved(r.end, &edits)));
        lines += formatted_lines(&edits);
        apply_format(host, window, path.clone(), edits, version).await?;
    }
    if !formats {
        return Ok(lines);
    }
    let options = FormatOptions {
        tab_size: if format.insert_spaces { format.width() } else { format.tab_size } as u32,
        insert_spaces: format.insert_spaces,
        on_save: false,
        tool: None,
    };
    let version = ops::doc::doc_snapshot(host, window, doc).await?.version;
    let edits = match scope {
        Scope::Changes => ops::lsp::lsp_format_changed(host, window, doc, options).await?,
        _ => ops::lsp::lsp_format(host, window, doc, range, options).await?,
    };
    if !edits.is_empty() {
        lines += formatted_lines(&edits);
        apply_format(host, window, path, edits, version).await?;
    }
    Ok(lines)
}

impl DocView {
    /// Reformat File…: the dialog opens once the host said whether the file has changes.
    pub(crate) fn reformat_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return self.say(Level::Info, "The file is read-only".into(), cx);
        }
        let path = self.path.clone();
        self.ask(
            move |host, w, _, doc, _| async move { Ok(tracked(&host, &w, doc, &path).await.1) },
            |this, has_changes, window, cx| {
                let last = choices(&this.backend);
                let has_selection = !this.state.read(cx).selected_range().is_empty();
                let can_rearrange = crate::tree::rearrangeable(&this.path);
                let name = this.name();
                let view = cx.entity();
                window.defer(cx, move |window, cx| {
                    let Some(ws) = Workspace::of_window(window, cx) else { return };
                    let dialog =
                        cx.new(|cx| ReformatDialog::new(name, last, has_changes, has_selection, can_rearrange, cx));
                    ws.update(cx, |ws, cx| {
                        cx.subscribe_in(&dialog, window, move |ws, dialog, event: &ReformatEvent, window, cx| {
                            ws.close_dialog(window, cx);
                            if *event == ReformatEvent::Run {
                                let d = dialog.read(cx);
                                let (scope, choices) = (d.scope, d.choices());
                                view.update(cx, |v, cx| v.reformat_run(scope, choices, window, cx));
                            }
                        })
                        .detach();
                        let focus = dialog.read(cx).focus.clone();
                        ws.show_dialog(dialog.into(), Some(focus), window, cx);
                    });
                });
            },
            window,
            cx,
        );
    }

    fn reformat_run(&mut self, scope: Scope, choices: Choices, window: &mut Window, cx: &mut Context<Self>) {
        crate::session::ui_store(&self.backend.dirs.data, "reformat", &choices);
        let whole = scope == Scope::File;
        let mut steps = Vec::new();
        if choices.optimize_imports {
            // Unused imports go first, as Optimize Imports does it.
            if is_script_language(&self.language) {
                steps.push(SaveStep::Source("source.removeUnusedImports", 0));
            }
            steps.push(SaveStep::OptimizeImports);
        }
        // Members move as a whole, so only a whole file is rearranged.
        if choices.rearrange && whole && crate::tree::rearrangeable(&self.path) {
            steps.push(SaveStep::Rearrange);
        }
        let range = (scope == Scope::Selection).then(|| {
            let s = self.state.read(cx);
            let r = s.selected_range();
            ide_core::Range::new(crate::lsp::pos_at(s.text(), r.start), crate::lsp::pos_at(s.text(), r.end))
        });
        let ktlint = whole && crate::ktlint::applies(&self.path);
        let (path, format) = (self.path.clone(), self.format_indent());
        self.ask(
            move |host, w, _, doc, _| async move {
                run(&host, &w, doc, path, scope, range, steps, format, !ktlint).await
            },
            move |this, lines, window, cx| {
                if ktlint {
                    return this.ktlint_format(window, cx);
                }
                this.say(Level::Info, formatted_message(lines), cx)
            },
            window,
            cx,
        );
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReformatEvent {
    Run,
    Close,
}

impl EventEmitter<ReformatEvent> for ReformatDialog {}

pub struct ReformatDialog {
    file: String,
    last: Choices,
    has_changes: bool,
    has_selection: bool,
    can_rearrange: bool,
    pub scope: Scope,
    optimize_imports: bool,
    rearrange: bool,
    focus: FocusHandle,
}

const SCOPES: [(Scope, &str); 3] =
    [(Scope::Changes, "Only VCS changed text"), (Scope::Selection, "Selected text"), (Scope::File, "Whole file")];

impl ReformatDialog {
    fn new(
        file: String,
        last: Choices,
        has_changes: bool,
        has_selection: bool,
        can_rearrange: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let scope = if has_selection && last.selection_only {
            Scope::Selection
        } else if has_changes && last.changed_text_only {
            Scope::Changes
        } else {
            Scope::File
        };
        let (optimize_imports, rearrange) = (last.optimize_imports, last.rearrange);
        let focus = cx.focus_handle();
        Self { file, last, has_changes, has_selection, can_rearrange, scope, optimize_imports, rearrange, focus }
    }

    fn offers(&self, scope: Scope) -> bool {
        match scope {
            Scope::Changes => self.has_changes,
            Scope::Selection => self.has_selection,
            Scope::File => true,
        }
    }

    /// The answers to remember: one that was not offered, or that another one hid, stays as it was.
    fn choices(&self) -> Choices {
        let decided = self.has_changes && self.scope != Scope::Selection;
        Choices {
            changed_text_only: if decided { self.scope == Scope::Changes } else { self.last.changed_text_only },
            selection_only: if self.has_selection { self.scope == Scope::Selection } else { self.last.selection_only },
            optimize_imports: self.optimize_imports,
            rearrange: self.rearrange,
        }
    }

    /// Up and Down go through the scopes that can be chosen.
    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let offered: Vec<Scope> = SCOPES.iter().map(|(s, _)| *s).filter(|s| self.offers(*s)).collect();
        let at = offered.iter().position(|s| *s == self.scope).unwrap_or_default();
        let next = if down { at + 1 } else { at.wrapping_sub(1) };
        if let Some(scope) = offered.get(next) {
            self.scope = *scope;
            cx.notify();
        }
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match e.keystroke.key.as_str() {
            "down" => self.step(true, cx),
            "up" => self.step(false, cx),
            // On a button Enter presses the button.
            "enter" if self.focus.is_focused(window) => cx.emit(ReformatEvent::Run),
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for ReformatDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let text = |s: &str| crate::locale::text(s);
        let scopes = RadioGroup::vertical("reformat-scope")
            .children(
                SCOPES
                    .iter()
                    .enumerate()
                    .map(|(i, (s, l))| Radio::new(("reformat-scope", i)).label(text(l)).disabled(!self.offers(*s))),
            )
            .selected_index(SCOPES.iter().position(|(s, _)| *s == self.scope))
            .on_click(cx.listener(|this, i: &usize, _, cx| {
                this.scope = SCOPES[*i].0;
                cx.notify();
            }));
        let can_rearrange = self.can_rearrange && self.scope == Scope::File;
        let imports = Checkbox::new("reformat-imports")
            .label(text("Optimize imports"))
            .checked(self.optimize_imports)
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                this.optimize_imports = *on;
                cx.notify();
            }));
        let rearrange = Checkbox::new("reformat-rearrange")
            .label(text("Rearrange entries"))
            .checked(self.rearrange && can_rearrange)
            .disabled(!can_rearrange)
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                this.rearrange = *on;
                cx.notify();
            }));
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().truncate().text_color(p.fg_secondary).child(self.file.clone()))
            .child(dialog::heading("Scope", cx))
            .child(scopes)
            .child(dialog::heading("Options", cx))
            .child(div().debug_selector(|| "reformat-imports".into()).child(imports))
            .child(div().debug_selector(|| "reformat-rearrange".into()).child(rearrange));
        let buttons = vec![
            Button::new("reformat-cancel")
                .small()
                .label(text("Cancel"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ReformatEvent::Close)))
                .into_any_element(),
            Button::new("reformat-run")
                .small()
                .primary()
                .label(text("Run"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ReformatEvent::Run)))
                .into_any_element(),
        ];
        let weak = cx.entity().downgrade();
        dialog::modal(
            "reformat-file",
            "Reformat File",
            px(400.),
            &self.focus,
            body,
            buttons,
            move |_, cx| {
                weak.update(cx, |_, cx| cx.emit(ReformatEvent::Close)).ok();
            },
            cx,
        )
        .on_key_down(cx.listener(Self::on_key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_position_follows_the_edits_before_it() {
        let edit = |a: (u32, u32), b: (u32, u32), text: &str| TextEdit {
            range: ide_core::Range::new(Pos::new(a.0, a.1), Pos::new(b.0, b.1)),
            new_text: text.into(),
        };
        let at = Pos::new(5, 4);
        assert_eq!(moved(at, &[edit((0, 0), (2, 0), "import a\n")]), Pos::new(4, 4));
        assert_eq!(moved(at, &[edit((5, 0), (5, 2), "  \u{e9}  ")]), Pos::new(5, 7));
        assert_eq!(moved(at, &[edit((5, 1), (5, 2), "x\nyz")]), Pos::new(6, 4));
        assert_eq!(moved(at, &[edit((6, 0), (7, 0), "")]), at);
    }
}
