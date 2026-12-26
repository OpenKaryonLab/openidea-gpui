//! The file open in the editor, as a chip in the composer (`composerContext.ts`): with the "Attach Open File" setting its
//! path goes along with the message, never its text.

use super::AgentPanel;
use crate::editor::EditorArea;
use crate::theme::{self, metrics};
use gpui_kit::*;
use ide_agent::EditorContext;
use ide_core::IpcPath;
use std::path::PathBuf;

/// A file taken off the message.
pub(super) struct Removed {
    path: PathBuf,
    /// Still the draft it was removed from; afterwards it stays off until another file is shown.
    draft: bool,
}

/// Whether `text` is a command, which goes to the agent as it is.
fn is_command(text: &str) -> bool {
    let first = text.split_whitespace().next().unwrap_or_default();
    text.starts_with('!')
        || first.strip_prefix('/').is_some_and(|word| {
            word.starts_with(|c: char| c.is_ascii_alphabetic())
                && word.chars().all(|c| c.is_ascii_alphanumeric() || "_:.-".contains(c))
        })
}

impl AgentPanel {
    /// The composer names the file `editors` shows.
    pub fn follow_editors(&mut self, editors: &Entity<EditorArea>, cx: &mut Context<Self>) {
        self.editors = Some(editors.downgrade());
        self._editors = Some(cx.observe(editors, |this, _, cx| {
            let path = this.editor_file(cx).map(|(path, ..)| path);
            if this.removed_file.as_ref().is_some_and(|r| !r.draft && Some(&r.path) != path.as_ref()) {
                this.removed_file = None;
            }
            if this.shown_file != path {
                this.shown_file = path;
                cx.notify();
            }
        }));
    }

    /// The active tab's file, whether it is in front, and whether it has unsaved changes.
    fn editor_file(&self, cx: &App) -> Option<(PathBuf, bool, bool)> {
        let editors = self.editors.as_ref()?.upgrade()?;
        let editors = editors.read(cx);
        let view = editors.active_tab()?.read(cx);
        ide_core::host_path::is_absolute_anywhere(&view.path)
            .then(|| (view.path.clone(), editors.active().is_some(), view.is_dirty()))
    }

    /// The open file to send along with the message, when it is one of the task's project.
    pub fn open_file_context(&self, cx: &App) -> Option<EditorContext> {
        let automated = self.selected_task().is_some_and(|t| t.automation.is_some());
        if !self.display.attach_open_file || automated || is_command(self.composer.read(cx).value().as_ref()) {
            return None;
        }
        let (path, visible, dirty) = self.editor_file(cx)?;
        if self.removed_file.as_ref().is_some_and(|r| r.path == path) {
            return None;
        }
        let root = self.backend.host.project(&self.backend.window).ok()?.root.clone();
        let inside = path.starts_with(&root) || self.cwd().is_some_and(|cwd| path.starts_with(cwd));
        inside.then_some(EditorContext { path: IpcPath(path), visible, dirty })
    }

    /// Leaves the open file out of the message being written, and of the next ones until another file is shown.
    pub fn remove_open_file(&mut self, cx: &mut Context<Self>) {
        if let Some((path, ..)) = self.editor_file(cx) {
            self.removed_file = Some(Removed { path, draft: true });
            cx.notify();
        }
    }

    pub(super) fn open_file_sent(&mut self) {
        if let Some(removed) = &mut self.removed_file {
            removed.draft = false;
        }
    }

    pub(super) fn open_file_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let file = self.open_file_context(cx)?;
        let p = *theme::palette(cx);
        let path = file.path.0;
        let name = path.file_name()?.to_string_lossy().into_owned();
        Some(
            div()
                .id("agent-open-file")
                .debug_selector(|| "agent-open-file".into())
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .max_w(px(240.))
                .px_1p5()
                .rounded(metrics::control_radius())
                .bg(p.hover)
                .text_size(metrics::fs_small())
                .child(crate::icons::icon(crate::icons::file_icon_name(&name), px(14.), cx))
                .child(div().min_w_0().truncate().child(name))
                .tooltip(theme::tooltip_raw(path.display().to_string()))
                .child(
                    div()
                        .id("agent-open-file-remove")
                        .debug_selector(|| "agent-open-file-remove".into())
                        .flex_none()
                        .cursor_pointer()
                        .text_color(p.fg_muted)
                        .child("\u{2715}")
                        .tooltip(theme::tooltip("Remove Open File"))
                        .on_click(cx.listener(|this, _, _, cx| this.remove_open_file(cx))),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_command_is_told_from_a_path() {
        for text in ["/compact", "/plugin:run now", "!ls"] {
            assert!(is_command(text), "{text}");
        }
        for text in ["", "fix it", "/tmp/x.rs is wrong", "see /compact"] {
            assert!(!is_command(text), "{text}");
        }
    }
}
