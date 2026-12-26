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

    /// Escape in the editor, once nothing else used it: runs the plugin commands bound to it whose `when` holds.
    pub(crate) fn run_plugin_escape(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let editor = self.editors.read(cx).active().map(|v| v.read(cx).state.read(cx).focus_handle(cx));
        if !editor.is_some_and(|f| f.is_focused(window)) {
            return false;
        }
        let commands = ui::escape_commands(&self.backend, cx);
        let any = !commands.is_empty();
        commands.into_iter().for_each(|run| self.run_plugin(run, cx));
        any
    }

    /// The plugins of the open project load, and those that run only in some projects start or stop.
    pub(crate) fn sync_project_plugins(&mut self, cx: &mut Context<Self>) {
        let (Some(plugins), Some(root)) = (self.backend.plugins(), self.backend.plugin_project()) else { return };
        self.refresh_plugins(cx);
        cx.background_spawn(async move { plugins.sync_project(&root) }).detach();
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
        if ui::set_window_facts(&self.backend, facts, cx) {
            self.status_bar.update(cx, |_, cx| cx.notify());
        }
    }

    pub(crate) fn on_plugin_event(&mut self, event: &PluginEvent, window: &mut Window, cx: &mut Context<Self>) {
        // What a plugin does in another project's window is not for this one, unless it ends something shown here.
        let ends = matches!(event, PluginEvent::DecorationsChanged { .. } | PluginEvent::TaskEnded { .. });
        if let (Some(id), Some(plugins), false) = (event.plugin_id(), self.backend.plugins(), ends)
            && !plugins.is_enabled_for_path(id, self.backend.plugin_project().as_deref())
        {
            return;
        }
        match event {
            PluginEvent::CommandsChanged => self.refresh_plugins(cx),
            PluginEvent::ConsoleRulesChanged { .. } | PluginEvent::ConsoleLinksChanged { .. } => {
                if let Some(plugins) = self.backend.plugins() {
                    super::console::refresh(&self.backend.window, &plugins, cx);
                }
            }
            PluginEvent::DecorationsChanged { plugin_id, sets } => {
                if let Some(plugins) = self.backend.plugins() {
                    super::decorations::set(&plugins, plugin_id, sets.clone(), cx);
                }
            }
            PluginEvent::ConflictResolved { path, .. } => {
                self.conflicts().clone().update(cx, |d, cx| d.resolved_by_plugin(path.0.clone(), cx))
            }
            PluginEvent::HttpEnvironmentChanged { environment, .. } => self.set_http_env(environment.clone(), cx),
            PluginEvent::ThemeChanged { theme } => {
                crate::plugins::apply_theme(theme.as_ref(), cx);
                cx.refresh_windows();
            }
            PluginEvent::Notification { plugin_id, level, title, body, actions } => {
                let level = super::prompts::level(*level);
                let text = if body.is_empty() { title.clone() } else { format!("{title}: {body}") };
                let buttons = actions.iter().map(|a| {
                    let run = ui::RunCommand {
                        plugin: plugin_id.clone(),
                        command: a.command.clone(),
                        arg: a.argument.clone(),
                        ..ui::RunCommand::default()
                    };
                    let ws = cx.weak_entity();
                    let press = move |_: &mut Window, cx: &mut App| {
                        ws.update(cx, |w, cx| w.run_plugin(run.clone(), cx)).ok();
                    };
                    (ui::label(&a.label), std::rc::Rc::new(press) as crate::prompt::NoticeAction)
                });
                let buttons = buttons.collect();
                self.overlay().update(cx, |o, cx| o.notify_with(level, text, buttons, cx));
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
            PluginEvent::PromptRequested { plugin_id, prompt_id, prompt } => {
                self.ask_plugin_prompt(plugin_id.clone(), prompt_id.clone(), prompt.clone(), window, cx);
            }
            PluginEvent::CommitRequested { request_id, request, .. } => {
                self.answer_plugin_commit(request_id, request, window, cx)
            }
            PluginEvent::RevealOutput { plugin_id, channel, text } => {
                self.reveal_plugin_output(plugin_id, channel, text, window, cx)
            }
            PluginEvent::OutputChanged { plugin_id, channel, text: Some(text) } => {
                self.plugin_output_changed(plugin_id, channel, text, window, cx)
            }
            PluginEvent::PromptClosed { prompt_id } => self.close_plugin_prompt(prompt_id, window, cx),
            PluginEvent::PromptWaiting { .. } => window.activate_window(),
            PluginEvent::ContextChanged { .. } => {
                ui::sync_tools_menu(&self.backend, false, cx);
                self.status_bar.update(cx, |_, cx| cx.notify());
                cx.notify()
            }
            PluginEvent::RunConfigurationsChanged { root, .. } => {
                if self.backend.plugin_project().as_deref() == Some(&**root) {
                    self.run_bar.read(cx).run().clone().update(cx, |r, cx| r.schedule_reload(cx));
                }
            }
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
            PluginEvent::OpenDiff { plugin_id, diff, file_name, at } => {
                let name =
                    file_name.clone().or_else(|| diff.title.clone()).unwrap_or_else(|| ui::plugin_name(plugin_id, cx));
                self.plugin_diff(diff, &name, *at, cx);
            }
            PluginEvent::OpenReviewDiff { session, diff, path, review, at, .. } => {
                self.plugin_discussion(session, diff, path, review, *at, cx);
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
                let page = page.as_deref();
                if super::settings::open_page(&self.backend, plugin_id, page, *permissions, window, cx).is_none() {
                    self.open_plugins(window, cx);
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
