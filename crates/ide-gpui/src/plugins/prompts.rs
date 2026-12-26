//! What a plugin's running command asks the user: a pick list, a line or a page of text, a yes or no, a file or folder,
//! or the host's own question about a network host. The call waits for an answer, so a question that leaves the screen
//! unanswered counts as dismissed ([`Reply`]), and a call that gave up takes its question away.

use crate::chooser::{Item, Page, Picked};
use crate::plugins::ui;
use crate::prompt::{Choice, Level, Prompt as Question};
use crate::workspace::Workspace;
use futures::FutureExt as _;
use gpui_kit::*;
use ide_host::plugins::{InstallPreview, PickerAction, PluginHost};
use ide_plugin::{NotificationLevel, PickItem, Prompt};
use std::cell::Cell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;

pub(super) fn level(level: NotificationLevel) -> Level {
    match level {
        NotificationLevel::Error => Level::Error,
        NotificationLevel::Warning => Level::Warning,
        _ => Level::Info,
    }
}

/// Answers one prompt; dropped without [`Reply::send`] it says that the user dismissed the question.
struct Reply {
    host: Arc<PluginHost>,
    id: String,
    answer: Option<Vec<String>>,
    /// The window of a list that searches: it ends its own session.
    session: Option<Arc<str>>,
    _asking: Rc<()>,
}

/// Tells a searching list's plugin that nobody waits for this search any more.
struct Lookup {
    host: Arc<PluginHost>,
    window: Arc<str>,
    id: String,
    request: u32,
}

impl Drop for Lookup {
    fn drop(&mut self) {
        let action = PickerAction::Cancel { request: self.request };
        self.host.picker_action(&self.window, &self.id, action).now_or_never();
    }
}

impl Reply {
    fn send(mut self, answer: Vec<String>) {
        self.answer = Some(answer);
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        match &self.session {
            Some(window) => {
                let action = PickerAction::Finish { keys: self.answer.take() };
                self.host.picker_action(window, &self.id, action).now_or_never();
            }
            None => {
                self.host.answer_prompt(&self.id, self.answer.take());
            }
        }
    }
}

/// The plugins' questions of one window: the one on screen and those waiting for it.
#[derive(Default)]
pub struct Prompts {
    /// The plugin, the question's id and the question.
    queue: VecDeque<(String, String, Prompt)>,
    /// Packages to ask about installing, after the question on screen.
    installs: VecDeque<(PathBuf, InstallPreview)>,
    asking: Option<(String, Weak<()>)>,
}

impl Prompts {
    /// The question on screen, by prompt id.
    pub fn asking(&self) -> Option<&str> {
        self.asking.as_ref().filter(|(_, alive)| alive.strong_count() > 0).map(|(id, _)| id.as_str())
    }
}

type Buttons = Vec<(&'static str, &'static str)>;

impl Workspace {
    /// Shows a plugin's question, once no other question is on screen.
    pub(crate) fn ask_plugin_prompt(
        &mut self,
        plugin: String,
        id: String,
        prompt: Prompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.plugin_prompts.queue.push_back((plugin, id, prompt));
        self.next_plugin_prompt(window, cx);
    }

    /// Asks whether the package at `path` may be installed, once no other question is on screen.
    pub(crate) fn ask_install(
        &mut self,
        path: PathBuf,
        preview: InstallPreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.plugin_prompts.installs.push_back((path, preview));
        self.next_plugin_prompt(window, cx);
    }

    /// The call behind `id` gave up.
    pub(crate) fn close_plugin_prompt(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.plugin_prompts.queue.retain(|(_, queued, _)| queued != id);
        if self.plugin_prompts.asking() == Some(id) {
            self.chooser.update(cx, |c, cx| c.close(window, cx));
            self.overlay.update(cx, |o, cx| o.dismiss(window, cx));
        }
        self.next_plugin_prompt(window, cx);
    }

    /// Asks the next question when nothing else is on screen; called whenever a question may have gone.
    pub(crate) fn next_plugin_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.plugin_prompts.asking().is_some() || self.overlay.read(cx).is_open() || self.chooser.read(cx).is_open()
        {
            return;
        }
        if let Some((path, preview)) = self.plugin_prompts.installs.pop_front() {
            return self.confirm_install(path, preview, window, cx);
        }
        let Some(host) = self.backend.plugins() else { return };
        let Some((plugin, id, prompt)) = self.plugin_prompts.queue.pop_front() else { return };
        let alive = Rc::new(());
        self.plugin_prompts.asking = Some((id.clone(), Rc::downgrade(&alive)));
        let session = matches!(prompt, Prompt::SearchPick { .. }).then(|| self.backend.window.clone());
        let reply = Reply { host, id, answer: None, session, _asking: alive };
        match prompt {
            Prompt::SearchPick { title, items, multiple } => {
                self.show_search_pick(title, items, multiple, reply, window, cx)
            }
            Prompt::QuickPick { title, items, multiple, anchor } => {
                let rows: Vec<Item> = items
                    .iter()
                    .map(|i| Item::new(i.label.clone()).detail(i.description.clone().unwrap_or_default()))
                    .collect();
                let keys: Vec<String> = items.into_iter().map(|i| i.key).collect();
                let at = anchor.and_then(|a| self.line_below(Path::new(&a.path), a.line, cx));
                let reply = Cell::new(Some(reply));
                let me = cx.weak_entity();
                let picked = move |picked: Picked, window: &mut Window, cx: &mut App| {
                    let rows = match picked {
                        Picked::Item(i) => vec![i],
                        Picked::Many(rows) => rows,
                        Picked::Text(_) | Picked::Keys(_) => return,
                    };
                    if let Some(reply) = reply.take() {
                        reply.send(rows.into_iter().filter_map(|i| keys.get(i).cloned()).collect());
                    }
                    me.update(cx, |this, cx| this.next_plugin_prompt(window, cx)).ok();
                };
                self.chooser.update(cx, |c, cx| {
                    c.show(title, "Search", rows, false, picked, window, cx);
                    c.set_multiple(multiple, cx);
                    c.set_anchor(at, cx);
                });
            }
            Prompt::Input { prompt, value, multiline } => {
                let value = value.unwrap_or_default();
                let question = Question {
                    title: prompt,
                    body: String::new(),
                    input: (!multiline).then(|| value.clone()),
                    choices: vec![
                        self.answering("OK", reply, |text| text.unwrap_or_default(), cx).primary(),
                        Choice::cancel(),
                    ],
                };
                self.overlay.update(cx, |o, cx| match multiline {
                    true => o.ask_message(question, &value, window, cx),
                    false => {
                        o.ask(question, window, cx);
                        if let Some(input) = o.input().cloned() {
                            input.update(cx, |i, cx| i.select_all(window, cx));
                        }
                    }
                });
            }
            Prompt::Confirm { title, message } => {
                self.ask_buttons(title, message, vec![("OK", "ok")], reply, window, cx);
            }
            Prompt::Message { level, title, message } => {
                let ok = self.answering("OK", reply, |_| String::new(), cx).primary();
                let question = Question { title, body: message, input: None, choices: vec![ok] };
                self.overlay.update(cx, |o, cx| o.ask_with_level(question, self::level(level), window, cx));
            }
            Prompt::NetPermission { host, session_only } => {
                let body = format!(
                    "A plugin wants to connect to {host}, which its manifest does not list. What it sends there leaves \
                     this computer."
                );
                let mut buttons = vec![("Allow Once", "once"), ("Allow for This Session", "session")];
                if !session_only {
                    buttons.push(("Always Allow", "always"));
                }
                self.ask_buttons(format!("Allow a connection to {host}?"), body, buttons, reply, window, cx);
            }
            Prompt::ProgramPermission { path } => {
                let plugin = ui::plugin_name(&plugin, cx);
                let text = match self.backend.is_remote() {
                    true => {
                        "Allow {name} to run {selected} on the remote host? This is equivalent to running arbitrary \
                         code on that host."
                    }
                    false => {
                        "Allow {name} to run {selected}? This is equivalent to running arbitrary code on this machine."
                    }
                };
                let body = crate::locale::messages(text, &[("name", &plugin), ("selected", &path)]);
                let allow = self.answering("Allow", reply, |_| "allow".to_owned(), cx).danger();
                let title = crate::locale::text("Approve plugin executable").to_string();
                let question = Question { title, body, input: None, choices: vec![allow, Choice::cancel()] };
                self.overlay.update(cx, |o, cx| o.ask_with_level(question, Level::Warning, window, cx));
            }
            Prompt::PickDirectory { title, .. } => {
                let options =
                    PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(title.into()) };
                self.pick_plugin_path(options, Vec::new(), reply, window, cx);
            }
            Prompt::PickFile { title, save: false, filters, .. } => {
                let options =
                    PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(title.into()) };
                let extensions = filters.into_iter().flat_map(|f| f.extensions).collect();
                self.pick_plugin_path(options, extensions, reply, window, cx);
            }
            Prompt::PickFile { save: true, name, .. } => {
                let folder = self.project.as_ref().map(|p| p.root.clone()).unwrap_or_default();
                let picked = cx.prompt_for_new_path(&folder, name.as_deref());
                cx.spawn_in(window, async move |this, cx| {
                    match picked.await {
                        Ok(Ok(Some(path))) => reply.send(vec![path.to_string_lossy().into_owned()]),
                        _ => drop(reply),
                    }
                    this.update_in(cx, |this, window, cx| this.next_plugin_prompt(window, cx)).ok();
                })
                .detach();
            }
        }
    }

    /// A list the plugin adds to as the user types.
    fn show_search_pick(
        &mut self,
        title: String,
        items: Vec<PickItem>,
        multiple: bool,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = |items: Vec<PickItem>| -> Vec<(Item, String)> {
            items.into_iter().map(|i| (Item::new(i.label).detail(i.description.unwrap_or_default()), i.key)).collect()
        };
        let (host, id, name) = (reply.host.clone(), reply.id.clone(), self.backend.window.clone());
        let last = Cell::new(0);
        let search = move |text: String, cursor: Option<String>, cx: &mut App| {
            last.set(last.get() + 1);
            let request = last.get();
            let lookup = Lookup { host: host.clone(), window: name.clone(), id: id.clone(), request };
            cx.background_spawn(async move {
                let action = PickerAction::Search { request, text, cursor };
                let page = lookup.host.picker_action(&lookup.window, &lookup.id, action).await;
                match page {
                    Ok(Some(page)) => Ok(Page { rows: rows(page.items), next: page.next }),
                    Ok(None) => Ok(Page::default()),
                    Err(e) => Err(e.message),
                }
            })
        };
        let reply = Cell::new(Some(reply));
        let me = cx.weak_entity();
        let picked = move |picked: Picked, window: &mut Window, cx: &mut App| {
            if let (Picked::Keys(keys), Some(reply)) = (picked, reply.take()) {
                reply.send(keys);
            }
            me.update(cx, |this, cx| this.next_plugin_prompt(window, cx)).ok();
        };
        self.chooser.update(cx, |c, cx| {
            c.show_paged(title, "Search", rows(items), search, picked, window, cx);
            c.set_multiple(multiple, cx);
        });
    }

    /// The button that answers with what `value` makes of the text field.
    fn answering(
        &self,
        label: &'static str,
        reply: Reply,
        value: impl FnOnce(Option<String>) -> String + 'static,
        cx: &Context<Self>,
    ) -> Choice {
        let me = cx.weak_entity();
        Choice::new(label, move |text, window, cx| {
            reply.send(vec![value(text)]);
            me.update(cx, |this, cx| this.next_plugin_prompt(window, cx)).ok();
        })
    }

    /// A question with a button per answer; Cancel and Escape dismiss it.
    fn ask_buttons(
        &mut self,
        title: String,
        body: String,
        buttons: Buttons,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reply = Rc::new(Cell::new(Some(reply)));
        let me = cx.weak_entity();
        let mut choices: Vec<Choice> = buttons
            .into_iter()
            .enumerate()
            .map(|(i, (label, value))| {
                let (reply, me) = (reply.clone(), me.clone());
                Choice::new(label, move |_, window, cx| {
                    if let Some(reply) = reply.take() {
                        reply.send(vec![value.to_owned()]);
                    }
                    me.update(cx, |this, cx| this.next_plugin_prompt(window, cx)).ok();
                })
                .primary_if(i == 0)
            })
            .collect();
        choices.push(Choice::cancel());
        let question = Question { title, body, input: None, choices };
        self.overlay.update(cx, |o, cx| o.ask(question, window, cx));
    }

    fn pick_plugin_path(
        &mut self,
        options: PathPromptOptions,
        extensions: Vec<String>,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            let refused = path.clone().filter(|p| !has_extension(p, &extensions));
            match path {
                Some(path) if refused.is_none() => reply.send(vec![path.to_string_lossy().into_owned()]),
                _ => drop(reply),
            }
            this.update_in(cx, |this, window, cx| {
                if let Some(path) = refused {
                    let text = format!("{} is not a file the plugin can use", path.display());
                    this.notify(crate::prompt::Level::Warning, text, cx);
                }
                this.next_plugin_prompt(window, cx);
            })
            .ok();
        })
        .detach();
    }
}

fn has_extension(path: &Path, wanted: &[String]) -> bool {
    let Some(ext) = path.extension() else { return wanted.is_empty() };
    wanted.is_empty() || wanted.iter().any(|w| w == "*" || ext.eq_ignore_ascii_case(w.trim_start_matches('.')))
}
