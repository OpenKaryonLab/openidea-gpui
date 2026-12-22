//! What a plugin's running code asks of the window it was run in, and how the window runs a plugin's command.

use super::requests::DatabaseTarget;
use super::ui::RunCommand;
use crate::editor::DocView;
use crate::prompt::{Choice, Level, Prompt};
use crate::workspace::{ToolId, Workspace};
use crate::{lsp, plugins::ui};
use gpui_kit::component::RopeExt as _;
use gpui_kit::*;
use ide_core::Pos;
use ide_host::plugins::{PluginEditor, PluginEvent};
use ide_plugin::NotificationLevel;
use std::path::Path;

/// The editor a plugin call is about: its file, its selections and the lines on screen.
pub fn editor_of(view: &DocView, cx: &App) -> PluginEditor {
    let s = view.state.read(cx);
    let selections = s
        .selections()
        .into_iter()
        .map(|(r, _)| ide_core::Range { start: lsp::pos_at(s.text(), r.start), end: lsp::pos_at(s.text(), r.end) })
        .collect();
    let map = s.display_map();
    let last = map.display_row_count().saturating_sub(1);
    let visible_lines = s.visible_row_range().filter(|r| !r.is_empty()).map(|rows| {
        let line = |row: usize| map.display_row_to_buffer_line(row.min(last)) as u32;
        (line(rows.start), line(rows.end - 1))
    });
    PluginEditor {
        path: view.path.to_string_lossy().into_owned(),
        language: view.language.clone(),
        selections,
        visible_lines,
    }
}

impl Workspace {
    /// Runs the plugin command Find Action chose.
    pub fn run_plugin_command(&mut self, cx: &mut Context<Self>) {
        if let Some((plugin, command)) = super::take_command(cx) {
            self.run_plugin(RunCommand { plugin, command, ..RunCommand::default() }, cx);
        }
    }

    /// Asks whether a plugin that waits for consent (linked, or asking for more since an update) may run.
    pub(crate) fn review_plugin(
        &mut self,
        plugin: &ide_host::plugins::PluginInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (me, id, consent) = (cx.weak_entity(), plugin.id.clone(), super::consent_to_run(plugin));
        let allow = Choice::new("Allow", move |_, _, cx| {
            me.update(cx, |this, cx| {
                let Some(plugins) = this.backend.plugins() else { return };
                let task = cx.background_spawn(async move { plugins.grant(&id, &consent) });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    this.update(cx, |this, cx| {
                        if let Err(e) = result {
                            this.notify(Level::Error, e.message, cx);
                        }
                        this.refresh_plugins(cx);
                    })
                    .ok();
                })
                .detach();
            })
            .ok();
        });
        let prompt = Prompt {
            title: crate::locale::message("Allow {name} to run?", "name", &plugin.name),
            body: super::run_text(plugin),
            input: None,
            choices: vec![allow.primary(), Choice::cancel()],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn plugin_editor(&self, cx: &App) -> Option<PluginEditor> {
        self.editors.read(cx).active().map(|view| editor_of(view.read(cx), cx))
    }

    /// Runs a plugin's command about the active editor; what goes wrong is a notification.
    pub fn run_plugin(&mut self, run: RunCommand, cx: &mut Context<Self>) {
        let task = self.plugin_call(run, None, cx);
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                this.update(cx, |this, cx| this.notify(Level::Error, e.message, cx)).ok();
            }
        })
        .detach();
    }

    /// Runs a plugin's command about the active editor for its answer; `chain` names the commands that led here.
    pub(super) fn plugin_call(
        &self,
        run: RunCommand,
        chain: Option<Vec<String>>,
        cx: &App,
    ) -> Task<ide_core::IdeResult<Option<String>>> {
        let plugins = self.backend.plugins();
        let editor = self.plugin_editor(cx);
        let paths = (!run.paths.is_empty()).then_some(run.paths);
        self.backend.call_trusted(cx, move |host, w| async move {
            let plugins = plugins.ok_or_else(|| ide_core::IdeError::not_found("no plugins"))?;
            if let Some(git) = run.git {
                let (plugin, command) = (run.plugin, run.command);
                return ide_host::plugins::commands::plugin_run_git_command(
                    &host, &plugins, &w, plugin, command, git, editor,
                )
                .await;
            }
            ide_host::plugins::commands::plugin_run_command(
                &host,
                &plugins,
                &w,
                run.plugin,
                run.command,
                run.arg,
                editor,
                paths,
                None,
                chain,
                None,
            )
            .await
        })
    }

    /// The point below `line` of an open editor of `path`, when that line is on screen.
    pub(crate) fn line_below(&self, path: &Path, line: u32, cx: &App) -> Option<Point<Pixels>> {
        let area = self.editors.read(cx);
        let view = area.active().filter(|v| v.read(cx).path == path)?;
        let s = view.read(cx).state.clone();
        let s = s.read(cx);
        let at = s.text().line_start_offset(line as usize);
        let row = s.row_bounds(line as usize)?;
        let x = s.range_to_bounds(&(at..at)).map_or(row.left(), |b| b.left());
        Some(point(x, row.bottom()))
    }

    /// Tells the menus what the active editor is.
    pub(crate) fn publish_plugin_facts(&self, cx: &mut App) {
        let mut facts = match self.editors.read(cx).active() {
            Some(view) => {
                let view = view.read(cx);
                let selection = !view.state.read(cx).selected_range().is_empty();
                ui::editor_facts(&view.path, &view.language, view.read_only, selection)
            }
            None => Default::default(),
        };
        facts.insert("projectOpen".into(), self.project.is_some().into());
        if let Some(project) = &self.project {
            facts.insert(super::when::PROJECT_ROOT.into(), project.root.to_string_lossy().into_owned().into());
        }
        ui::set_window_facts(&self.backend.window, facts, cx);
    }

    pub(crate) fn on_plugin_event(&mut self, event: &PluginEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            PluginEvent::CommandsChanged => self.refresh_plugins(cx),
            PluginEvent::ConsoleRulesChanged { .. } | PluginEvent::ConsoleLinksChanged { .. } => {
                if let Some(plugins) = self.backend.plugins() {
                    super::console::refresh(&plugins, cx);
                }
            }
            PluginEvent::DecorationsChanged { plugin_id, sets } => super::decorations::set(plugin_id, sets.clone(), cx),
            PluginEvent::ThemeChanged { theme } => {
                crate::plugins::apply_theme(theme.as_ref(), cx);
                cx.refresh_windows();
            }
            PluginEvent::Notification { level, title, body, .. } => {
                let level = match level {
                    NotificationLevel::Error => Level::Error,
                    NotificationLevel::Warning => Level::Warning,
                    _ => Level::Info,
                };
                let text = if body.is_empty() { title.clone() } else { format!("{title}: {body}") };
                self.notify(level, text, cx);
            }
            PluginEvent::CopyToClipboard { text, .. } => cx.write_to_clipboard(ClipboardItem::new_string(text.clone())),
            PluginEvent::OpenUrl { url, .. } if url.starts_with("https://") || url.starts_with("http://") => {
                cx.open_url(url)
            }
            PluginEvent::OpenLocation { path, line, column, .. } => {
                let pos = Pos { line: *line, col: *column };
                self.open_file(path.0.clone(), Some(pos), window, cx);
            }
            PluginEvent::EditorOpen { path, selection, .. } => {
                self.open_file(path.0.clone(), selection.map(|r| r.start), window, cx);
            }
            PluginEvent::PromptRequested { prompt_id, prompt, .. } => {
                self.ask_plugin_prompt(prompt_id.clone(), prompt.clone(), window, cx);
            }
            PluginEvent::PromptClosed { prompt_id } => self.close_plugin_prompt(prompt_id, window, cx),
            PluginEvent::PromptWaiting { .. } => window.activate_window(),
            PluginEvent::ContextChanged { .. } => cx.notify(),
            PluginEvent::StatusItemChanged { .. } | PluginEvent::WindowStatusItemChanged { .. } => {
                self.status_bar.update(cx, |bar, cx| bar.refresh_plugin_items(cx));
            }
            PluginEvent::TaskStarted { .. } | PluginEvent::TaskProgress { .. } | PluginEvent::TaskEnded { .. } => {
                self.status_bar.update(cx, |bar, cx| bar.plugin_task(event, cx));
            }
            PluginEvent::SubscriptionsChanged => self.refresh_plugin_events(cx),
            PluginEvent::WebsocketReady { plugin_id, connection } => {
                let ready = ide_plugin::WebsocketReady { plugin_id: plugin_id.clone(), connection: *connection };
                self.post_plugin_event(ide_plugin::WorkbenchEvent::WebsocketReady(ready), cx);
            }
            PluginEvent::WindowRequest { plugin_id, request_id, request } => {
                self.plugin_request(plugin_id, request_id, request, window, cx)
            }
            PluginEvent::ExecuteCommand { request_id, id, arg, chain } => {
                self.plugin_execute(request_id.clone(), id, arg.clone(), chain.clone(), window, cx)
            }
            PluginEvent::ClipboardRequested { request_id, .. } => self.plugin_clipboard(request_id, cx),
            PluginEvent::ContentTabReply { plugin_id, request_id, reply } => {
                self.plugin_content_reply(plugin_id, request_id, reply, window, cx)
            }
            PluginEvent::OpenDiff { plugin_id, diff, file_name } => {
                let name =
                    file_name.clone().or_else(|| diff.title.clone()).unwrap_or_else(|| ui::plugin_name(plugin_id, cx));
                let labels = (diff.left_label.clone(), diff.right_label.clone());
                self.plugin_diff(name, (diff.left.clone(), diff.right.clone()), labels, cx);
            }
            PluginEvent::OpenDatabaseConsole { source_id, sql, .. } => {
                self.plugin_database(source_id.clone(), DatabaseTarget::Console { sql: sql.clone() }, window, cx)
            }
            PluginEvent::OpenDatabaseTable { source_id, schema, table, .. } => {
                let target = DatabaseTarget::Table { schema: schema.clone(), table: table.clone() };
                self.plugin_database(source_id.clone(), target, window, cx)
            }
            PluginEvent::OpenAgentTask { task_id, prompt } => {
                self.show_tool(ToolId::Agent, cx);
                let panel = self.agent_panel();
                panel.update(cx, |p, cx| p.open_with_prompt(task_id.clone(), prompt.clone(), cx));
                window.focus(&panel.read(cx).composer().focus_handle(cx), cx);
            }
            PluginEvent::OpenProject { path, .. } => self.open_project(path.into(), None, window, cx),
            // Asked when a command runs that an older version's plugin has no consent for yet.
            PluginEvent::ConsentRequested { plugin_id, .. } => {
                if let Some(Ok(plugin)) = self.backend.plugins().map(|p| p.info_of(plugin_id)) {
                    self.review_plugin(&plugin, window, cx);
                }
            }
            PluginEvent::OpenSettings { plugin_id, page, permissions } => {
                match super::settings::page_id(plugin_id, page.as_deref(), *permissions, cx) {
                    Some(page) => crate::settings::open(self.backend.clone(), Some(&page), window, cx),
                    None => drop(self.open_plugins(window, cx)),
                }
            }
            PluginEvent::ViewChanged { plugin_id, view } => {
                for panel in self.plugin_panels.values() {
                    panel.update(cx, |p, cx| p.changed(plugin_id, view, cx));
                }
            }
            PluginEvent::RevealView { plugin_id, view } => self.reveal_plugin_view(plugin_id, view, window, cx),
            PluginEvent::ViewBadgeChanged { plugin_id, view, badge } => {
                let key = (plugin_id.clone(), view.clone());
                match badge {
                    Some(badge) => self.view_badges.insert(key, badge.clone()),
                    None => self.view_badges.remove(&key),
                };
                // The tabs of a group show the badges of its views.
                for panel in self.plugin_panels.values() {
                    panel.update(cx, |_, cx| cx.notify());
                }
                cx.notify();
            }
            PluginEvent::ProjectViewRefresh { plugin_id, view_id, directory } => {
                let pane = (plugin_id.clone(), view_id.clone());
                self.tree().clone().update(cx, |t, cx| t.refresh_pane(&pane, directory.as_ref().map(|d| &*d.0), cx));
            }
            PluginEvent::ProjectViewSelect { plugin_id, view_id, path, focus } => {
                let pane = (view_id != crate::tree::panes::PROJECT).then(|| (plugin_id.clone(), view_id.clone()));
                self.show_tool(ToolId::Project, cx);
                let tree = self.tree().clone();
                tree.update(cx, |t, cx| {
                    t.choose_pane(pane, cx);
                    t.select_opened(&path.0, window, cx);
                });
                if *focus {
                    window.focus(&tree.focus_handle(cx), cx);
                }
            }
            PluginEvent::EditorRanges { path, ranges, reveal } => {
                self.plugin_editor_ranges(&path.0, ranges, *reveal, cx)
            }
            _ => {}
        }
    }

    /// Selects or only shows `ranges` in an editor of `path` that is open already.
    fn plugin_editor_ranges(&mut self, path: &Path, ranges: &[ide_core::Range], reveal: bool, cx: &mut Context<Self>) {
        let Some(view) = self.editors.read(cx).tabs().iter().find(|v| v.read(cx).path == path).cloned() else { return };
        let Some(first) = ranges.first().copied() else { return };
        view.update(cx, |v, cx| {
            if reveal {
                return v.show_line(first.start.line, cx);
            }
            v.state.update(cx, |s, cx| {
                let text = s.text().clone();
                let at = |r: &ide_core::Range| lsp::offset_of(&text, r.start)..lsp::offset_of(&text, r.end);
                let sels: Vec<_> = ranges.iter().map(|r| (at(r), false)).collect();
                s.set_selections(&sels, cx);
            });
        });
    }
}
