//! Code › Fill Missing Arguments and Fill All Arguments: the named arguments a Kotlin call lacks for the overload it
//! fits, inserted as a snippet whose tab stops walk the values left to fill. One overload applies at once; several are
//! listed to pick from.

use crate::editor::DocView;
use crate::prompt::Level;
use crate::templates::{Entry, Row};
use gpui_kit::*;
use ide_lsp::types::KotlinFill;

actions!(kotlinfill, [FillMissingArguments, FillAllArguments]);

impl DocView {
    /// Asks for the overloads the call at the caret fits and applies the fill, or lists them when there are several.
    /// `defaults` also fills the parameters that have a default value.
    pub(crate) fn fill_arguments(&mut self, defaults: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return self.say(Level::Info, "Cannot perform refactoring. The file is read-only".into(), cx);
        }
        let (caret, rev) = (self.state.read(cx).cursor(), self.decor.rev);
        self.ask(
            move |host, w, _, doc, pos| async move {
                Ok(ide_host::ops::lsp::lsp_kotlin_fill_arguments(&host, &w, doc, pos, defaults).await)
            },
            move |this, found, window, cx| {
                if this.decor.rev != rev || this.state.read(cx).cursor() != caret {
                    return;
                }
                match found {
                    Ok(fills) => this.apply_fills(fills, window, cx),
                    Err(e) => this.say(Level::Info, format!("Cannot perform refactoring. {}", e.message), cx),
                }
            },
            window,
            cx,
        );
    }

    /// Applies `fills`: the only one at once as a snippet, several after the pick from a list.
    pub fn apply_fills(&mut self, fills: Vec<KotlinFill>, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.state.read(cx).text().clone();
        // Every overload of one call inserts at the same place, so one end serves them all.
        let Some(end) = fills.first().map(|f| crate::lsp::offset_of(&text, f.range.end)) else { return };
        let mut rows: Vec<Row> = fills
            .into_iter()
            .map(|f| Row {
                label: f.label,
                description: String::new(),
                typed: String::new(),
                boost: 0,
                from: end - crate::lsp::offset_of(&text, f.range.start),
                snippet: f.snippet,
                postfix: false,
            })
            .collect();
        if rows.len() == 1 {
            self.apply_row(&rows[0], end, window, cx);
            return self.state.update(cx, |s, cx| s.focus(window, cx));
        }
        let at = self.state.read(cx).range_to_bounds(&(end..end)).unwrap_or_default();
        let entries = rows
            .iter()
            .enumerate()
            .map(|(i, r)| Entry {
                id: i.to_string(),
                label: r.label.clone(),
                description: String::new(),
                body: String::new(),
                variables: Vec::new(),
                mnemonic: None,
                template: false,
            })
            .collect();
        self.surround = Some(crate::tplui::Surround {
            at: point(at.origin.x, at.origin.y + at.size.height),
            entries,
            range: end..end,
            selection: String::new(),
            indent: String::new(),
            postfix: std::mem::take(&mut rows),
            rev: Some(self.decor.rev),
        });
        cx.notify();
    }
}
