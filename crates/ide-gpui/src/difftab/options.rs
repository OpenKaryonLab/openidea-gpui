//! The Diff Options menu: which whitespace counts as a difference, how changes are marked, and wrapped lines. The last
//! choice is remembered for the next diff.

use super::DiffTab;
use crate::ctxpop::{self, Row};
use gpui_kit::component::diff::DiffInlineUnit;
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use std::path::Path;

const KEY: &str = "diff-options";

/// Whitespace that does not count as a difference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Ignore {
    #[default]
    None,
    /// At the start and the end of a line.
    Trim,
    /// Anywhere in a line.
    Whitespace,
}

impl Ignore {
    const ALL: [(Self, &str); 3] =
        [(Self::None, "None"), (Self::Trim, "Trim whitespaces"), (Self::Whitespace, "Ignore whitespaces")];

    /// What two lines are compared by.
    pub(super) fn key(self, line: &str) -> String {
        let line = line.trim_end_matches(['\n', '\r']);
        match self {
            Self::None => line.to_owned(),
            Self::Trim => line.trim().to_owned(),
            Self::Whitespace => line.split_whitespace().collect(),
        }
    }
}

/// What is marked inside the lines of a change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Highlight {
    Lines,
    #[default]
    Words,
    Characters,
}

impl Highlight {
    const ALL: [(Self, &str); 3] = [(Self::Lines, "Lines"), (Self::Words, "Words"), (Self::Characters, "Characters")];

    pub(super) fn unit(self) -> Option<DiffInlineUnit> {
        match self {
            Self::Lines => None,
            Self::Words => Some(DiffInlineUnit::Word),
            Self::Characters => Some(DiffInlineUnit::Character),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Options {
    pub ignore: Ignore,
    pub highlight: Highlight,
    /// Long lines wrap, whatever the editor does.
    pub soft_wrap: bool,
    pub whitespaces: bool,
    /// The two sides scroll together.
    pub sync_scroll: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            ignore: Ignore::None,
            highlight: Highlight::Words,
            soft_wrap: false,
            whitespaces: false,
            sync_scroll: true,
        }
    }
}

impl Options {
    pub(super) fn load(data: &Path) -> Self {
        crate::session::ui_load(data, KEY).unwrap_or_default()
    }
}

const WRAP: usize = 100;
const WHITESPACES: usize = 101;
const SYNC: usize = 102;
const HIGHLIGHT: usize = 10;

impl DiffTab {
    pub fn options(&self) -> Options {
        self.options
    }

    pub fn set_options(&mut self, options: Options, window: &mut Window, cx: &mut Context<Self>) {
        let before = std::mem::replace(&mut self.options, options);
        crate::session::ui_store(&self.git.read(cx).backend().dirs.data, KEY, &options);
        if before.highlight != options.highlight {
            self.state.update(cx, |s, cx| s.set_inline_unit(options.highlight.unit(), cx));
        }
        if (before.soft_wrap, before.whitespaces) != (options.soft_wrap, options.whitespaces) {
            self.apply_options(window, cx);
        }
        if (before.ignore, before.highlight) != (options.ignore, options.highlight) {
            self.rebuild(cx);
        }
        cx.notify();
    }

    pub(super) fn options_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.options_at?;
        let o = self.options;
        // Only the two editors of the side-by-side viewer scroll apart and show whitespace.
        let editors = self.shown().is_some();
        let mut rows = vec![
            Row::item(SYNC, "Synchronize Scrolling").active(o.sync_scroll).when(editors),
            Row::Sep,
            Row::Sub {
                label: "Ignore Differences".into(),
                rows: (Ignore::ALL.iter().enumerate())
                    .map(|(i, (value, label))| Row::item(i, *label).active(o.ignore == *value))
                    .collect(),
            },
        ];
        rows.push(Row::Sub {
            label: "Highlighting Differences".into(),
            rows: (Highlight::ALL.iter().enumerate())
                .map(|(i, (value, label))| Row::item(HIGHLIGHT + i, *label).active(o.highlight == *value))
                .collect(),
        });
        rows.extend([
            Row::Sep,
            Row::item(WHITESPACES, "Show Whitespaces").active(o.whitespaces).when(editors),
            Row::item(WRAP, "Soft-Wrap").active(o.soft_wrap),
        ]);
        let me = cx.weak_entity();
        let pick = {
            let me = me.clone();
            move |id: usize| -> ctxpop::Pick {
                let me = me.clone();
                Box::new(move |_, window, cx| {
                    me.update(cx, |t, cx| {
                        t.options_at = None;
                        let mut o = t.options;
                        match id {
                            WRAP => o.soft_wrap = !o.soft_wrap,
                            WHITESPACES => o.whitespaces = !o.whitespaces,
                            SYNC => o.sync_scroll = !o.sync_scroll,
                            HIGHLIGHT.. => o.highlight = Highlight::ALL[id - HIGHLIGHT].0,
                            _ => o.ignore = Ignore::ALL[id].0,
                        }
                        t.set_options(o, window, cx);
                    })
                    .ok();
                })
            }
        };
        let close = move |_: &mut Window, cx: &mut App| {
            me.update(cx, |t, cx| {
                t.options_at = None;
                cx.notify();
            })
            .ok();
        };
        Some(ctxpop::menu("diff-options-menu", at, &rows, pick, close, cx).into_any_element())
    }
}
