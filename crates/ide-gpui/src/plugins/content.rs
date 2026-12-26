//! A plugin's content tab: a text it wrote, with buttons that hand the text back to it.

use crate::backend::Backend;
use crate::editor::TabMark;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, InputEvent, RopeExt as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_plugin::{ContentAction, ContentTab, ContentTabAction, ContentTabReply};
use std::path::PathBuf;

/// The editor tab key of content tab `key` of `plugin`.
pub fn tab_key(plugin: &str, key: &str) -> String {
    format!("plugin-content:{plugin}/{key}")
}

/// The key of the tab of an output channel, apart from the keys a plugin gives its own tabs.
fn output_key(channel: &str) -> String {
    format!("\u{1f}output/{channel}")
}

/// The host's bound on an output channel; a full one drops its start.
const OUTPUT_MAX: usize = 1 << 20;
/// How much of a full channel's text finds where the text on screen goes on.
const OUTPUT_ANCHOR: usize = 1024;
/// Identical lines match everywhere; past this, writing the text anew is cheaper than searching.
const OUTPUT_ATTEMPTS: usize = 32;

/// What turns an output that shows `shown` into one that shows `next`: the bytes gone from its start and what follows
/// its end. `None` when it is another text.
fn output_change<'a>(shown: &str, next: &'a str) -> Option<(usize, &'a str)> {
    if let Some(tail) = next.strip_prefix(shown) {
        return Some((0, tail));
    }
    if next.len() < OUTPUT_MAX - 4 {
        return None;
    }
    let anchor = &next[..next.floor_char_boundary(OUTPUT_ANCHOR)];
    let found = shown.match_indices(anchor).take(OUTPUT_ATTEMPTS);
    found.into_iter().find_map(|(at, _)| Some((at, next.strip_prefix(&shown[at..])?)))
}

const OUTPUT_PAUSE: std::time::Duration = std::time::Duration::from_millis(100);

/// Writes only what changed of an output, so the selection and the lines on screen stay.
fn write_output(e: &mut EditorState, shown: &str, next: String, window: &mut Window, cx: &mut Context<EditorState>) {
    let change = output_change(shown, &next).filter(|_| e.text() == shown);
    let Some((gone, tail)) = change else { return e.set_value(next, window, cx) };
    let mut edits = Vec::new();
    if !tail.is_empty() {
        edits.push((shown.len()..shown.len(), tail.to_owned()));
    }
    if gone > 0 {
        edits.push((0..gone, String::new()));
    }
    let after: Vec<_> = e
        .selections()
        .into_iter()
        .map(|(r, reversed)| (r.start.saturating_sub(gone)..r.end.saturating_sub(gone), reversed))
        .collect();
    let (y, rows) = (e.scroll_y_f64(), e.display_map().display_row_count());
    let added = tail.matches('\n').count();
    e.set_readonly(false, cx);
    e.edit_atomic(&edits, &after, window, cx);
    e.set_readonly(true, cx);
    e.clear_history();
    let dropped = if gone > 0 { (rows + added).saturating_sub(e.display_map().display_row_count()) } else { 0 };
    e.set_scroll_y_f64((y + dropped as f64 * f64::from(crate::viewopts::code_line_height())).min(0.), cx);
}

pub struct ContentView {
    backend: Backend,
    workspace: WeakEntity<Workspace>,
    plugin: String,
    key: String,
    title: String,
    file_name: Option<String>,
    editor: Entity<EditorState>,
    read_only: bool,
    actions: Vec<ContentAction>,
    /// The text last loaded or saved.
    clean: String,
    /// The action waiting for the plugin, its number and the text it was given.
    waiting: Option<(String, u64, String)>,
    serial: u64,
    status: String,
    error: String,
    /// The text of an output channel that is not on screen yet.
    output: Option<String>,
    _changes: Subscription,
}

impl ContentView {
    pub fn new(
        backend: Backend,
        workspace: WeakEntity<Workspace>,
        plugin: String,
        tab: ContentTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = tab.file_name.clone().unwrap_or_default();
        let language = tab
            .language
            .clone()
            .unwrap_or_else(|| backend.host.languages.detect(std::path::Path::new(&name), None).0.clone());
        let grammar = crate::syntax::grammar_of(&backend.host, &language);
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .line_number(true)
                .gutter_order(theme::GUTTER_ORDER)
                .language(grammar)
                .default_value(tab.content.clone());
            state.set_readonly(tab.read_only, cx);
            state
        });
        let changes = cx.subscribe(&editor, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.mark(cx);
                cx.notify();
            }
        });
        Self {
            backend,
            workspace,
            plugin,
            key: tab.key,
            title: tab.title,
            file_name: tab.file_name,
            editor,
            read_only: tab.read_only,
            actions: tab.actions,
            clean: tab.content,
            waiting: None,
            serial: 0,
            status: String::new(),
            error: String::new(),
            output: None,
            _changes: changes,
        }
    }

    pub fn editor(&self) -> &Entity<EditorState> {
        &self.editor
    }

    pub fn status(&self) -> &str {
        if self.error.is_empty() { &self.status } else { &self.error }
    }

    pub fn is_dirty(&self, cx: &App) -> bool {
        !self.read_only && self.editor.read(cx).text() != self.clean.as_str()
    }

    /// The plugin opened the tab again: its new text replaces a text the user has not changed.
    fn reopen(&mut self, tab: ContentTab, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_dirty(cx) {
            let shown = &self.clean;
            self.editor.update(cx, |e, cx| {
                if tab.read_only {
                    write_output(e, shown, tab.content.clone(), window, cx);
                } else {
                    e.set_value(tab.content.clone(), window, cx);
                }
                e.set_readonly(tab.read_only, cx);
            });
            (self.clean, self.read_only) = (tab.content, tab.read_only);
        }
        (self.title, self.file_name, self.actions) = (tab.title, tab.file_name, tab.actions);
        cx.notify();
    }

    /// Shows what an output channel holds now, with its end if that was on screen; a burst of writes shows once.
    fn set_output(&mut self, text: String, window: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.output.replace(text).is_some() {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(OUTPUT_PAUSE).await;
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        let Some(text) = this.output.take() else { return };
                        let end = this.shows_end(cx);
                        let shown = std::mem::replace(&mut this.clean, text.clone());
                        this.editor.update(cx, |e, cx| write_output(e, &shown, text, window, cx));
                        if end {
                            this.scroll_to_end(cx);
                        }
                    })
                })
                .ok();
        })
        .detach();
    }

    fn shows_end(&self, cx: &App) -> bool {
        let e = self.editor.read(cx);
        let (count, line) = (e.display_map().display_row_count(), f64::from(crate::viewopts::code_line_height()));
        // A scroll that is not on screen yet counts too.
        let below = |rows: usize| rows as f64 - e.scroll_y_f64() / line >= count as f64;
        e.visible_row_range().is_none_or(|rows| rows.end >= count || below(rows.len()))
    }

    fn scroll_to_end(&self, cx: &mut App) {
        self.editor.update(cx, |e, cx| {
            // The rows are laid out with the first frame; until then the lines count.
            let rows = e.display_map().display_row_count().max(e.text().lines_len()) as f64;
            e.set_scroll_y_f64(-rows * f64::from(crate::viewopts::code_line_height()), cx)
        });
    }

    fn mark(&self, cx: &mut Context<Self>) {
        let mark = self.is_dirty(cx).then(|| (TabMark::Warning, crate::locale::text("Modified")));
        let (workspace, key) = (self.workspace.clone(), tab_key(&self.plugin, &self.key));
        cx.defer(move |cx| {
            workspace.update(cx, |w, cx| w.editors().update(cx, |a, cx| a.set_extra_mark(&key, mark, cx))).ok();
        });
    }

    /// Hands the text to the plugin as `action`.
    pub fn run(&mut self, action: &str, cx: &mut Context<Self>) {
        if self.waiting.is_some() {
            return;
        }
        let Some(plugins) = self.backend.plugins() else { return };
        self.serial += 1;
        let (serial, text) = (self.serial, self.editor.read(cx).text().to_string());
        self.waiting = Some((action.to_owned(), serial, text.clone()));
        (self.status, self.error) = Default::default();
        let request = ContentTabAction {
            request_id: serial.to_string(),
            key: self.key.clone(),
            action: action.to_owned(),
            content: text,
        };
        if let Err(e) = plugins.content_tab_action(&self.backend.window, &self.plugin, request) {
            (self.waiting, self.error) = (None, e.message);
        }
        cx.spawn(async move |this, cx| {
            // The host forgets an action after this long.
            cx.background_executor().timer(std::time::Duration::from_secs(15)).await;
            this.update(cx, |this, cx| {
                if this.waiting.as_ref().is_some_and(|(_, s, _)| *s == serial) {
                    this.waiting = None;
                    this.error = crate::locale::text("The plugin did not answer").into();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.actions.iter().find(|a| a.save).map(|a| a.id.clone()) {
            self.run(&id, cx);
        }
    }

    pub(super) fn reply(
        &mut self,
        request: &str,
        reply: &ContentTabReply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, _, sent)) = self.waiting.take_if(|(_, serial, _)| serial.to_string() == request) else { return };
        if let Some(text) = &reply.content {
            // What was typed since the action began is not replaced.
            if self.editor.read(cx).text() == sent.as_str() {
                self.editor.update(cx, |e, cx| e.set_value(text.clone(), window, cx));
            }
        }
        if reply.saved == Some(true) {
            self.clean = reply.content.clone().unwrap_or(sent);
        }
        if let Some(read_only) = reply.read_only {
            self.read_only = read_only;
            self.editor.update(cx, |e, cx| e.set_readonly(read_only, cx));
        }
        self.status = reply.status.clone().unwrap_or_default();
        self.error = reply.error.clone().unwrap_or_default();
        self.mark(cx);
        cx.notify();
    }
}

impl Focusable for ContentView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.read(cx).focus_handle(cx)
    }
}

impl Render for ContentView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let busy = self.waiting.is_some();
        let bar = (!self.actions.is_empty() || !self.status().is_empty()).then(|| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(p.border)
                .children(self.actions.clone().into_iter().map(|a| {
                    let id = SharedString::from(format!("plugin-content-{}", a.id));
                    let selector = id.to_string();
                    Button::new(id)
                        .debug_selector(move || selector.clone())
                        .small()
                        .when(a.primary, |b| b.primary())
                        .label(a.label)
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| this.run(&a.id, cx)))
                }))
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(metrics::fs_small())
                        .text_color(if self.error.is_empty() { p.fg_muted } else { p.danger })
                        .child(self.status().to_owned()),
                )
        });
        div()
            .on_action(cx.listener(|this, _: &crate::workspace::SaveAll, _, cx| {
                this.save(cx);
                cx.propagate();
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(p.island)
            .children(bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .font_family(theme::CODE_FONT)
                    .text_size(crate::viewopts::code_size())
                    .child(Editor::new(&self.editor).h_full()),
            )
    }
}

impl Workspace {
    /// Shows an output channel of a plugin in a tab of its own, at its end; an open one that was scrolled up stays
    /// where it is.
    pub(super) fn reveal_plugin_output(
        &mut self,
        plugin: &str,
        channel: &str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = ContentTab {
            key: output_key(channel),
            title: crate::locale::message("Output: {channel}", "channel", channel),
            file_name: None,
            language: Some("plaintext".into()),
            content: text.to_owned(),
            read_only: true,
            actions: Vec::new(),
        };
        let key = tab_key(plugin, &output_key(channel));
        let end = self.plugin_content(&key, cx).is_none_or(|v| v.read(cx).shows_end(cx));
        self.open_plugin_content(plugin, tab, window, cx);
        if let Some(view) = self.plugin_content(&key, cx).filter(|_| end) {
            view.update(cx, |v, cx| v.scroll_to_end(cx));
        }
    }

    pub(super) fn plugin_output_changed(
        &mut self,
        plugin: &str,
        channel: &str,
        text: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let window = window.window_handle();
        if let Some(view) = self.plugin_content(&tab_key(plugin, &output_key(channel)), cx) {
            view.update(cx, |v, cx| v.set_output(text.to_owned(), window, cx));
        }
    }

    pub(super) fn open_plugin_content(
        &mut self,
        plugin: &str,
        tab: ContentTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = tab_key(plugin, &tab.key);
        let title = tab.title.clone();
        let view = self.plugin_content(&key, cx);
        if let Some(view) = &view {
            view.update(cx, |v, cx| v.reopen(tab.clone(), window, cx));
        }
        let (backend, me) = (self.backend.clone(), cx.weak_entity());
        let plugin = plugin.to_owned();
        self.editors.update(cx, |area, cx| {
            let make = |cx: &mut Context<crate::editor::EditorArea>| {
                cx.new(|cx| ContentView::new(backend, me, plugin, tab, window, cx)).into()
            };
            area.open_extra(&key, title, "ft-text", make, cx);
        });
        if let Some(view) = self.plugin_content(&key, cx) {
            let focus = view.focus_handle(cx);
            window.focus(&focus, cx);
        }
    }

    pub fn plugin_content(&self, key: &str, cx: &App) -> Option<Entity<ContentView>> {
        self.editors.read(cx).extra(key)?.downcast().ok()
    }

    pub(super) fn plugin_content_reply(
        &mut self,
        plugin: &str,
        request: &str,
        reply: &ContentTabReply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prefix = format!("plugin-content:{plugin}/");
        let keys: Vec<String> =
            self.editors.read(cx).extra_keys().into_iter().filter(|k| k.starts_with(&prefix)).collect();
        for key in keys {
            let Some(view) = self.plugin_content(&key, cx) else { continue };
            if view.read(cx).waiting.as_ref().is_none_or(|(_, serial, _)| serial.to_string() != request) {
                continue;
            }
            let (name, title) = (view.read(cx).file_name.clone(), view.read(cx).title.clone());
            view.update(cx, |v, cx| v.reply(request, reply, window, cx));
            if let Some(diff) = &reply.diff {
                let shown = ide_plugin::FileDiff {
                    left: Some(diff.left.clone()),
                    right: Some(diff.right.clone()),
                    left_label: diff.left_label.clone(),
                    right_label: diff.right_label.clone(),
                    title: None,
                };
                self.plugin_diff(&shown, &name.unwrap_or_else(|| title.clone()), None, cx);
            }
            return;
        }
    }

    /// A plugin's two texts in the diff viewer, scrolled to `at`; `name` picks the highlighting and is no file of the
    /// disk.
    pub(super) fn plugin_diff(
        &mut self,
        diff: &ide_plugin::FileDiff,
        name: &str,
        at: Option<ide_plugin::DiffPosition>,
        cx: &mut Context<Self>,
    ) -> Entity<crate::difftab::DiffTab> {
        let (base, sides, names) = diff_parts(diff, name);
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let tab = cx.new(|cx| crate::difftab::DiffTab::texts(git, weak, PathBuf::from(base), sides, names, cx));
        self.editors().clone().update(cx, |a, cx| a.open_diff(tab.clone(), cx));
        if let Some(at) = at {
            let side = super::change_review::side(at.side);
            tab.update(cx, |t, cx| t.show_line(side, at.line as usize + 1, cx));
        }
        tab
    }
}

/// The file name, the two texts and the names of the sides the diff viewer shows for a plugin's diff.
pub(super) fn diff_parts(diff: &ide_plugin::FileDiff, name: &str) -> (String, (String, String), (String, String)) {
    let base = name.rsplit(['/', '\\']).next().filter(|n| !n.is_empty()).unwrap_or("diff").to_owned();
    let names = (
        diff.left_label.clone().unwrap_or_else(|| crate::locale::text("Before").into()),
        diff.right_label.clone().unwrap_or_else(|| crate::locale::text("After").into()),
    );
    let sides = (diff.left.clone().unwrap_or_default(), diff.right.clone().unwrap_or_default());
    (base, sides, names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn an_output_changes_only_where_it_was_written() {
        assert_eq!(output_change("one\n", "one\ntwo"), Some((0, "two")));
        assert_eq!(output_change("one", "one"), Some((0, "")));
        assert_eq!(output_change("one", "two"), None, "cleared and written again");
        let line = |i: usize| format!("line {i} of the output\n");
        let mut shown: String = (0..)
            .map(line)
            .scan(0, |n, l| {
                *n += l.len();
                (*n < OUTPUT_MAX).then_some(l)
            })
            .collect();
        shown.push_str(&"y".repeat(OUTPUT_MAX - shown.len()));
        let gone = line(0).len() + line(1).len();
        let next = format!("{}{}", &shown[gone..], "x".repeat(gone));
        assert_eq!(output_change(&shown, &next), Some((gone, "x".repeat(gone).as_str())));
        shown = "same\n".repeat(OUTPUT_MAX / 5);
        let next = format!("{}end", &shown[5..]);
        let (gone, tail) = output_change(&shown, &next).unwrap();
        assert_eq!(format!("{}{tail}", &shown[gone..]), next, "identical lines");
    }
}
