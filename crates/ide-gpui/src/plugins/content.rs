//! A plugin's content tab: a text it wrote, with buttons that hand the text back to it.

use crate::backend::Backend;
use crate::editor::TabMark;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_plugin::{ContentAction, ContentTab, ContentTabAction, ContentTabReply};
use std::path::PathBuf;

/// The editor tab key of content tab `key` of `plugin`.
pub fn tab_key(plugin: &str, key: &str) -> String {
    format!("plugin-content:{plugin}/{key}")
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
            self.editor.update(cx, |e, cx| {
                e.set_value(tab.content.clone(), window, cx);
                e.set_readonly(tab.read_only, cx);
            });
            (self.clean, self.read_only) = (tab.content, tab.read_only);
        }
        (self.title, self.file_name, self.actions) = (tab.title, tab.file_name, tab.actions);
        cx.notify();
    }

    fn mark(&self, cx: &mut Context<Self>) {
        let mark = self.is_dirty(cx).then(|| (TabMark::Warning, crate::locale::text("Modified").into()));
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
                self.plugin_diff(
                    name.unwrap_or_else(|| title.clone()),
                    (Some(diff.left.clone()), Some(diff.right.clone())),
                    (diff.left_label.clone(), diff.right_label.clone()),
                    cx,
                );
            }
            return;
        }
    }

    /// A plugin's two texts in the diff viewer; `name` picks the highlighting and is no file of the disk.
    pub(super) fn plugin_diff(
        &mut self,
        name: String,
        (left, right): (Option<String>, Option<String>),
        (left_label, right_label): (Option<String>, Option<String>),
        cx: &mut Context<Self>,
    ) {
        let base = name.rsplit(['/', '\\']).next().filter(|n| !n.is_empty()).unwrap_or("diff").to_owned();
        let names = (
            left_label.unwrap_or_else(|| crate::locale::text("Before").into()),
            right_label.unwrap_or_else(|| crate::locale::text("After").into()),
        );
        let sides = (left.unwrap_or_default(), right.unwrap_or_default());
        self.open_texts_diff(PathBuf::from(base), sides, names, cx);
    }
}
