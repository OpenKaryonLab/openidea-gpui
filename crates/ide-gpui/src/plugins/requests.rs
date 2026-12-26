//! What a plugin asks of its window and waits for: runs, terminals, configurations, comparisons, databases, the
//! clipboard and other commands.

use super::ui::RunCommand;
use crate::difftab::ChainFile;
use crate::prompt::Level;
use crate::run::Exit;
use crate::workspace::{ToolId, Workspace};
use base64::Engine as _;
use gpui_kit::*;
use ide_core::{DebugSessionId, IdeError, IdeResult};
use ide_host::plugins::{ClipboardAnswer, CommandAnswer, WindowRequest};
use ide_plugin::{RevisionComparison, RunConfigDraft};
use ide_run::RunConfig;

/// The parameter that ties a run to the plugin operation that started it.
const OPERATION: &str = "plugin.operation";

/// A debug session a plugin started, until it ends.
pub struct PluginDebug {
    operation: String,
    session: Option<DebugSessionId>,
    config: String,
}

/// `draft` over the saved configuration it names, or a new one of its type.
fn drafted(plugin: &str, draft: RunConfigDraft, saved: Option<&RunConfig>, fresh: u32) -> Result<RunConfig, String> {
    let kind = format!("{}{plugin}:{}", ide_run::EXTERNAL_PREFIX, draft.type_id);
    if saved.is_some_and(|c| c.kind != kind) {
        return Err(format!("Run configuration \"{}\" is not of type \"{}\"", saved.unwrap().id, draft.type_id));
    }
    let id = draft.id.filter(|id| !id.is_empty()).unwrap_or_else(|| format!("{kind}:{fresh:08x}"));
    let mut config = saved.cloned().unwrap_or_else(|| RunConfig {
        id: id.clone(),
        name: String::new(),
        kind,
        command: String::new(),
        args: Vec::new(),
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    });
    config.id = id;
    config.name = draft.name;
    if let Some(command) = draft.command {
        config.command = command;
    }
    config.args = draft.args;
    config.cwd = draft.cwd.map(|c| std::path::PathBuf::from(c).into());
    config.env = draft.env.into_iter().collect();
    config.extras.params.extend(draft.params);
    config.allow_parallel = draft.allow_parallel;
    config.detected = false;
    Ok(config)
}

fn fresh_id() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| (d.as_micros() & 0xffff_ffff) as u32)
}

impl Workspace {
    fn answer_plugin(&self, request: &str, answer: Result<Option<String>, String>) {
        if request.is_empty() {
            return;
        }
        if let Some(plugins) = self.backend.plugins() {
            let answer = match answer {
                Ok(value) => CommandAnswer::Value(value),
                Err(message) => CommandAnswer::Failed(message),
            };
            plugins.answer_command(&self.backend.window, request, answer);
        }
    }

    fn answer_plugin_with<T: 'static>(
        &self,
        request: String,
        task: Task<IdeResult<T>>,
        then: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) -> Result<Option<String>, String> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                let answer = match result {
                    Ok(value) => then(this, value, window, cx),
                    Err(e) => Err(e.message),
                };
                this.answer_plugin(&request, answer);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn plugin_request(
        &mut self,
        plugin: &str,
        id: &str,
        request: &WindowRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match request.clone() {
            WindowRequest::Run { operation, config, debug } => self.plugin_run(operation, *config, debug, cx),
            WindowRequest::StopRun { id: run } => {
                self.stop_plugin_run(&run, cx);
                self.answer_plugin(id, Ok(None));
            }
            WindowRequest::UpsertRunConfiguration { draft } => {
                let run = self.run_bar.read(cx).run().clone();
                let saved = draft
                    .id
                    .as_ref()
                    .and_then(|id| run.read(cx).configs().iter().find(|c| !c.detected && &c.id == id).cloned());
                match drafted(plugin, draft, saved.as_ref(), fresh_id()) {
                    Ok(config) => {
                        let task = run.update(cx, |r, cx| r.save_checked(config.clone(), cx));
                        self.answer_plugin_with(id.to_owned(), task, move |_, _, _, _| Ok(Some(config.id)), window, cx);
                    }
                    Err(message) => self.answer_plugin(id, Err(message)),
                }
            }
            WindowRequest::OpenEditConfigurations { config_id } => {
                let config = config_id
                    .and_then(|id| self.run_bar.read(cx).run().read(cx).configs().iter().find(|c| c.id == id).cloned());
                self.run_bar.update(cx, |bar, cx| match config {
                    Some(config) => bar.edit_with(config, window, cx),
                    None => bar.edit(false, window, cx),
                });
                self.answer_plugin(id, Ok(None));
            }
            WindowRequest::Terminal { operation, key, title, .. } => {
                self.show_tool(ToolId::Terminal, cx);
                let key = format!("{plugin}/{key}");
                let term = self.terminal().clone();
                let (plugins, id) = (self.backend.plugins(), id.to_owned());
                let me = cx.weak_entity();
                // The panel reads this window's project, so it opens the tab once this update is over.
                window.defer(cx, move |window, cx| {
                    if let Some(plugins) = plugins {
                        term.update(cx, |t, cx| t.plugin_tab(plugins, operation, key, title, window, cx));
                    }
                    me.update(cx, |this, _| this.answer_plugin(&id, Ok(None))).ok();
                });
            }
            WindowRequest::RevisionComparison { comparison, .. } => {
                self.plugin_comparison(id.to_owned(), comparison, window, cx)
            }
            WindowRequest::DatabaseConnect { id: source } => {
                self.show_tool(ToolId::Database, cx);
                let task = self.database_panel().update(cx, |d, cx| d.connect(source, cx));
                self.answer_plugin_with(id.to_owned(), task, |_, _, _, _| Ok(None), window, cx);
            }
            WindowRequest::ContentTab { tab } => {
                self.open_plugin_content(plugin, tab, window, cx);
                self.answer_plugin(id, Ok(None));
            }
            WindowRequest::MavenReload => {
                let maven = self.maven().clone();
                let found = maven.read(cx).model().is_some_and(|m| !m.projects.is_empty());
                if found {
                    maven.update(cx, |m, cx| m.reload(cx));
                }
                // A reload can take minutes; `build-synced` tells how it went.
                self.answer_plugin(id, if found { Ok(None) } else { Err("The project has no Maven build".into()) });
            }
            WindowRequest::MavenRun { pom, goals, debug, name, save_configuration } => {
                let mut config = match self.maven().read(cx).goals_of(&pom, &goals) {
                    Ok(config) => config,
                    Err(message) => return self.answer_plugin(id, Err(message)),
                };
                if let Some(name) = name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                    config.name = name.to_owned();
                }
                let run = self.run_bar.read(cx).run().clone();
                if save_configuration {
                    config.id = format!("user:{:x}", fresh_id());
                    let task = run.update(cx, |r, cx| r.save_checked(config, cx));
                    return self.answer_plugin_with(id.to_owned(), task, |_, _, _, _| Ok(None), window, cx);
                }
                if debug {
                    let (debugger, me) = (self.debugger().clone(), cx.weak_entity());
                    let failed = Box::new(move |result: Result<Option<DebugSessionId>, String>, cx: &mut App| {
                        if let Err(message) = result {
                            me.update(cx, |this, cx| this.notify(Level::Error, message, cx)).ok();
                        }
                    });
                    cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_reporting(config, failed, cx)));
                } else {
                    self.show_tool(ToolId::Run, cx);
                    cx.defer(move |cx| run.update(cx, |r, cx| r.start(config, cx)));
                }
                self.answer_plugin(id, Ok(None));
            }
        }
    }

    fn plugin_run(&mut self, operation: String, config: RunConfig, debug: bool, cx: &mut Context<Self>) {
        if !debug {
            self.show_tool(ToolId::Run, cx);
            let (run, me) = (self.run_bar.read(cx).run().clone(), cx.weak_entity());
            return cx.defer(move |cx| {
                run.update(cx, |r, cx| {
                    r.start_then(
                        config,
                        move |_, exit: Option<Exit>, cx| {
                            // The host reports the exit of a process that ran; only a run that never started is told here.
                            me.update(cx, |this, _| {
                                let (code, stopped) = exit.map_or((None, false), |e| (e.code, e.stopped));
                                this.finish_plugin_operation(&operation, code, stopped);
                            })
                            .ok();
                        },
                        cx,
                    )
                });
            });
        }
        let config_id = config.id.clone();
        self.plugin_debugs.push(PluginDebug { operation: operation.clone(), session: None, config: config_id });
        let (debugger, me) = (self.debugger().clone(), cx.weak_entity());
        cx.defer(move |cx| {
            let started = Box::new(move |result: Result<Option<DebugSessionId>, String>, cx: &mut App| {
                me.update(cx, |this, cx| {
                    let at = this.plugin_debugs.iter().position(|d| d.operation == operation);
                    match (result, at) {
                        (Ok(Some(session)), Some(at)) => this.plugin_debugs[at].session = Some(session),
                        (Err(message), at) => {
                            at.map(|at| this.plugin_debugs.remove(at));
                            this.notify(Level::Error, message, cx);
                            this.finish_plugin_operation(&operation, None, false);
                        }
                        (Ok(None), Some(at)) => {
                            this.plugin_debugs.remove(at);
                            this.finish_plugin_operation(&operation, None, false);
                        }
                        (Ok(_), None) => {}
                    }
                })
                .ok();
            });
            debugger.update(cx, |d, cx| d.start_reporting(config, started, cx));
        });
    }

    fn finish_plugin_operation(&self, operation: &str, status: Option<i32>, stopped: bool) {
        if let Some(plugins) = self.backend.plugins() {
            plugins.finish_operation(&self.backend.window, operation, status, stopped);
        }
    }

    /// Reports the plugins' debug sessions that ended.
    pub(crate) fn check_plugin_debugs(&mut self, cx: &mut Context<Self>) {
        if self.plugin_debugs.iter().all(|d| d.session.is_none()) {
            return;
        }
        let debugger = self.debugger().read(cx);
        let live: Vec<DebugSessionId> = debugger.sessions().into_iter().map(|(id, _)| id).collect();
        let finished = debugger.finished().map(|f| (f.config.as_ref().map(|c| c.id.clone()), f.code));
        let (gone, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.plugin_debugs)
            .into_iter()
            .partition(|d| d.session.is_some_and(|id| !live.contains(&id)));
        self.plugin_debugs = rest;
        for debug in gone {
            let code =
                finished.as_ref().filter(|(id, _)| id.as_ref() == Some(&debug.config)).and_then(|(_, code)| *code);
            self.finish_plugin_operation(&debug.operation, code, code.is_none());
        }
    }

    /// Stops the run `id`: a run's id, or the operation of a run a plugin started that has no process yet.
    fn stop_plugin_run(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(debug) = self.plugin_debugs.iter().find(|d| d.operation == id) {
            if let Some(session) = debug.session {
                self.debugger().update(cx, |d, cx| d.close_session(session, cx));
            }
            return;
        }
        let run = self.run_bar.read(cx).run().clone();
        run.update(cx, |r, cx| {
            let tab = (0..r.tab_count()).find(|t| {
                r.run_id(*t).is_some_and(|run| run.0.to_string() == id)
                    || r.tab_config(*t).is_some_and(|c| c.extras.params.get(OPERATION).is_some_and(|op| op == id))
            });
            if let Some(tab) = tab {
                r.stop(tab, cx);
            }
        });
    }

    fn plugin_comparison(
        &mut self,
        id: String,
        comparison: RevisionComparison,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let RevisionComparison { repository, left, right, .. } = comparison;
        let root = std::path::PathBuf::from(&repository);
        let (from, to) = (left.clone(), right.clone());
        let task = self.backend.call(cx, move |host, w| async move {
            ide_host::ops::vcs::vcs_diff_revisions(&host, &w, Some(repository.into()), from, to).await
        });
        self.answer_plugin_with(
            id,
            task,
            move |this, files, _, cx| {
                if files.is_empty() {
                    let short = |r: &str| r.chars().take(8).collect::<String>();
                    let text = crate::locale::messages(
                        "No differences between {other} and {current}",
                        &[("other", &short(&left)), ("current", &short(&right))],
                    );
                    this.notify(Level::Info, text, cx);
                    return Ok(None);
                }
                let chain = files
                    .into_iter()
                    .map(|f| ChainFile { path: root.join(&f.path), old: f.old_path.map(|o| root.join(o)) })
                    .collect();
                this.open_revs_diff(chain, 0, left, right, cx);
                Ok(None)
            },
            window,
            cx,
        );
    }

    /// Runs `id` for a plugin: another plugin's command, or an action of the IDE by its keymap id.
    pub(super) fn plugin_execute(
        &mut self,
        request: String,
        id: &str,
        arg: Option<String>,
        chain: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let command = super::ui::commands(&self.backend.window, cx)
            .into_iter()
            .find(|c| format!("plugin.{}.{}", c.plugin, c.decl.id) == id);
        if let Some(command) = command {
            let run = RunCommand { plugin: command.plugin, command: command.decl.id, arg, ..RunCommand::default() };
            let task = self.plugin_call(run, Some(chain), cx);
            return self.answer_plugin_with(request, task, |_, value, _, _| Ok(value), window, cx);
        }
        if let Some(launch) = self.executor_launch(id, arg.as_deref(), cx) {
            let started = launch.map(|(config, debug)| match debug {
                true => self.debug_config(config, cx),
                false => self.run_bar.read(cx).run().clone().update(cx, |r, cx| r.start(config, cx)),
            });
            return self.answer_plugin(&request, started.map(|()| None));
        }
        let action = crate::keymap::keymap_actions().into_iter().find(|a| a.id == id);
        match action {
            // What a menu would show dimmed did not run.
            Some(a) if !window.is_action_available(a.action.as_ref(), cx) => {
                self.answer_plugin(&request, Err(format!("the action {id:?} is disabled")));
            }
            Some(a) => {
                window.dispatch_action(a.action, cx);
                self.answer_plugin(&request, Ok(None));
            }
            None => {
                if let Some(plugins) = self.backend.plugins() {
                    plugins.answer_command(&self.backend.window, &request, CommandAnswer::NotFound);
                }
            }
        }
    }

    /// What the action `pluginExecutor.<plugin>.run` or `.debug` starts: the configuration `arg` names, or the selected
    /// one, with the Java agent of that plugin, and whether to debug it. `None` for any other id.
    pub fn executor_launch(&self, id: &str, arg: Option<&str>, cx: &App) -> Option<Result<(RunConfig, bool), String>> {
        let (plugin, how) = id.strip_prefix("pluginExecutor.")?.rsplit_once('.')?;
        let debug = match how {
            "run" => false,
            "debug" => true,
            _ => return None,
        };
        let info = self.backend.plugins()?.info_of(plugin).ok().filter(|p| p.enabled)?;
        let agent = info.java_agent.filter(|a| a.executor.is_some())?;
        if !agent.approved {
            return Some(Err(format!("the java.agent permission of {} is not allowed", info.name)));
        }
        let run = self.run_bar.read(cx).run().read(cx);
        let config = match arg.filter(|a| !a.is_empty()) {
            Some(id) => run.configs().iter().find(|c| c.id == id),
            None => run.selected_config(),
        };
        let Some(mut config) = config.cloned() else { return Some(Err("no such run configuration".into())) };
        if self.backend.is_remote() || config.extras.target.is_some() || !ide_run::java_agent::applies(&config.kind) {
            return Some(Err(format!("{:?} does not start a JVM on this machine", config.name)));
        }
        config.extras.executor = Some(plugin.to_owned());
        Some(Ok((config, debug)))
    }

    pub(super) fn plugin_clipboard(&self, request: &str, cx: &App) {
        let Some(plugins) = self.backend.plugins() else { return };
        let item = cx.read_from_clipboard();
        let entries = item.as_ref().map(|i| i.entries()).unwrap_or_default();
        let text = item.as_ref().and_then(|i| i.text());
        let png = entries.iter().find_map(|e| match e {
            ClipboardEntry::Image(image) if image.format == ImageFormat::Png => {
                Some(base64::engine::general_purpose::STANDARD.encode(&image.bytes))
            }
            _ => None,
        });
        plugins.answer_clipboard(&self.backend.window, request, ClipboardAnswer::Content { text, png });
    }

    /// Opens the query console or the rows of a table of data source `source` for a plugin.
    pub(super) fn plugin_database(
        &mut self,
        source: String,
        open: DatabaseTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task = self.backend.call(cx, move |host, w| async move {
            let sources = ide_host::ops::db::db_sources(&host, &w)?;
            sources
                .into_iter()
                .find(|s| s.id == source)
                .ok_or_else(|| IdeError::not_found(format!("no data source {source}")))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match (result, open) {
                (Ok(source), DatabaseTarget::Table { schema, table }) => {
                    this.open_db_table(source, schema, table, window, cx)
                }
                (Ok(source), DatabaseTarget::Console { sql }) => {
                    let key = crate::db::console_key(&source.id);
                    this.open_db_console(source, window, cx);
                    let console =
                        this.editors.read(cx).extra(&key).and_then(|v| v.downcast::<crate::db::Console>().ok());
                    if let (Some(sql), Some(console)) = (sql, console) {
                        console.update(cx, |c, cx| {
                            // What the user wrote stays; the plugin's statement goes below it.
                            let old = c.editor().read(cx).value().to_string();
                            let text = if old.trim().is_empty() { sql } else { format!("{}\n\n{sql}", old.trim_end()) };
                            c.set_text(&text, window, cx);
                        });
                    }
                }
                (Err(e), _) => this.notify(Level::Error, e.message, cx),
            })
            .ok();
        })
        .detach();
    }
}

pub(super) enum DatabaseTarget {
    Console { sql: Option<String> },
    Table { schema: String, table: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn draft(id: Option<&str>) -> RunConfigDraft {
        RunConfigDraft {
            id: id.map(Into::into),
            type_id: "deploy".into(),
            name: "Deploy".into(),
            args: vec!["--now".into()],
            params: vec![("env".into(), "prod".into())],
            ..RunConfigDraft::default()
        }
    }

    #[test]
    fn a_draft_makes_a_configuration_or_changes_the_saved_one() {
        let new = drafted("a.b", draft(None), None, 0x1f).unwrap();
        assert_eq!((new.id.as_str(), new.kind.as_str()), ("plugin:a.b:deploy:0000001f", "plugin:a.b:deploy"));
        let mut saved = new.clone();
        saved.command = "ship".into();
        saved.extras.params.insert("kept".into(), "yes".into());
        let changed = drafted("a.b", draft(Some(&saved.id)), Some(&saved), 0).unwrap();
        assert_eq!((changed.id, changed.command.as_str()), (saved.id.clone(), "ship"));
        assert_eq!(changed.extras.params.len(), 2, "the parameters the draft does not name stay");
        saved.kind = "shell".into();
        assert!(drafted("a.b", draft(Some(&saved.id)), Some(&saved), 0).is_err());
    }
}
