//! Run SQL Script: the statements of a file, run on every selected data source or schema in turn. The backend reads
//! and splits the file, so a large script never passes through the window.

use super::*;
use futures::StreamExt as _;
use ide_host::ops::{Channel, db::ExecutionEvent};

/// The script being run.
pub struct Run {
    pub file: String,
    /// The database it runs on now.
    pub database: String,
    /// Statements done and in the script, on that database.
    pub done: u32,
    pub total: u32,
    request: RequestId,
    stopped: bool,
}

/// A data source, and the schema the statements run in when one was selected.
type Target = (String, Option<String>);

#[derive(Default)]
struct Tally {
    ran: usize,
    failed: usize,
    /// The first thing that went wrong, with the database it happened on.
    error: Option<String>,
}

/// The sentence that closes a run on `databases` databases.
fn summary(ran: usize, databases: usize) -> String {
    let one = |n: usize| if n == 1 { "" } else { "s" };
    locale::messages(
        &format!("Script finished: {{ran}} statement{} on {{databases}} database{}", one(ran), one(databases)),
        &[("ran", &ran.to_string()), ("databases", &databases.to_string())],
    )
}

impl DatabasePanel {
    /// The databases a script runs on: every selected data source and schema once, else the only data source.
    pub(super) fn script_targets(&self) -> Vec<Target> {
        let mut out: Vec<Target> = Vec::new();
        for node in self.selection() {
            let target = match node {
                Node::Source(id) => (id, None),
                Node::Schema(id, schema) => (id, Some(schema)),
                Node::Table(id, ..) | Node::Column(id, ..) => (id, None),
            };
            if !out.contains(&target) {
                out.push(target);
            }
        }
        if let ([], [only]) = (out.as_slice(), self.sources.as_slice()) {
            out.push((only.id.clone(), None));
        }
        out
    }

    /// Run SQL Script…: asks for the file.
    pub fn ask_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.script.is_some() || self.script_targets().is_empty() {
            return;
        }
        let asked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(locale::text("Run SQL Script")),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = asked.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.run_script(path, cx)).ok();
            }
        })
        .detach();
    }

    /// Runs the script `path` on the selected databases, one after the other. A connection the run opened is closed
    /// again; one that was open stays.
    pub fn run_script(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let targets = self.script_targets();
        if self.script.is_some() || targets.is_empty() {
            return;
        }
        self.script = Some(Run {
            file: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            database: String::new(),
            done: 0,
            total: 0,
            request: RequestId::next(),
            stopped: false,
        });
        cx.notify();
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let mut tally = Tally::default();
            let count = targets.len();
            for target in targets {
                let Ok(Some(task)) = this.update(cx, |this, cx| this.start_script(&target, &path, generation, cx))
                else {
                    break;
                };
                let (mut events, task, name) = task;
                let mut error = None;
                while let Some(event) = events.next().await {
                    match event {
                        ExecutionEvent::Completed { outcome, .. } => match outcome.error {
                            None => tally.ran += 1,
                            Some(e) => {
                                tally.failed += 1;
                                error.get_or_insert(e);
                            }
                        },
                        ExecutionEvent::Done { error: Some(e) } if e.kind != ide_core::error::ErrorKind::Cancelled => {
                            error.get_or_insert(e.message);
                        }
                        ExecutionEvent::Prepared { total } => {
                            this.update(cx, |this, cx| {
                                if let Some(run) = &mut this.script {
                                    run.total = total;
                                    cx.notify();
                                }
                            })
                            .ok();
                            continue;
                        }
                        _ => continue,
                    }
                    this.update(cx, |this, cx| {
                        if let Some(run) = &mut this.script {
                            run.done += 1;
                            cx.notify();
                        }
                    })
                    .ok();
                }
                if let Err(e) = task.await {
                    error.get_or_insert(e.message);
                }
                if let Some(e) = error {
                    tally.error.get_or_insert(format!("{name}: {e}"));
                }
            }
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                let stopped = this.script.take().is_some_and(|r| r.stopped);
                this.report(&tally, count, stopped, cx);
                this.reload_tables(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Starts the script on one database: its events, the call itself and the name to show; `None` when the run was
    /// stopped or belongs to a project that is gone.
    #[allow(clippy::type_complexity)]
    fn start_script(
        &mut self,
        (id, schema): &Target,
        path: &Path,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> Option<(futures::channel::mpsc::UnboundedReceiver<ExecutionEvent>, Task<ide_core::IdeResult<()>>, String)>
    {
        if self.generation != generation {
            return None;
        }
        let source = self.source(id).map(|s| s.name.clone()).unwrap_or_else(|| id.clone());
        let name = schema.as_ref().map_or(source.clone(), |s| format!("{source}/{s}"));
        let run = self.script.as_mut().filter(|r| !r.stopped)?;
        (run.database, run.done, run.total) = (name.clone(), 0, 0);
        let request = run.request;
        cx.notify();
        let (tx, rx) = futures::channel::mpsc::unbounded();
        let (id, schema, path) = (id.clone(), schema.clone(), path.to_owned());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let open = ops::db::db_connected(&host, &w)?.contains(&id);
            let channel = Channel::new(move |event| {
                tx.unbounded_send(event).ok();
            });
            let result =
                ops::db::db_execute_file_stream(&host, &w, request, id.clone(), path, 1, schema, Some(1), channel)
                    .await;
            if !open {
                ops::db::db_disconnect(&host, &w, id, None).await?;
            }
            result
        });
        Some((rx, task, name))
    }

    /// Stops the script after the statement it is at; the databases after it are left alone.
    pub fn stop_script(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = &mut self.script {
            run.stopped = true;
            ops::project::cancel_request(&self.backend.host, run.request);
            cx.notify();
        }
    }

    pub fn script(&self) -> Option<&Run> {
        self.script.as_ref()
    }

    fn report(&mut self, tally: &Tally, databases: usize, stopped: bool, cx: &mut Context<Self>) {
        let mut text = if stopped {
            locale::message("Script stopped after {ran} statements", "ran", &tally.ran.to_string())
        } else {
            summary(tally.ran, databases)
        };
        if tally.failed > 0 {
            let failed = tally.failed.to_string();
            text = format!("{text}. {}", locale::message("Failed: {count}", "count", &failed));
        }
        if let Some(error) = &tally.error {
            text = format!("{text}\n{error}");
        }
        let level = if tally.error.is_some() { Level::Warning } else { Level::Info };
        self.overlay.clone().update(cx, |o, cx| o.notify(level, text, cx));
    }

    /// Reads the tables shown again: a script may have changed them.
    fn reload_tables(&mut self, cx: &mut Context<Self>) {
        let shown: Vec<_> = self.tables.keys().filter(|(id, _)| self.connected.contains(id)).cloned().collect();
        for (id, schema) in shown {
            self.load_tables(id, schema, cx);
        }
        self.columns.clear();
        let open: Vec<Node> = self.expanded.iter().filter(|n| matches!(n, Node::Table(..))).cloned().collect();
        for table in open {
            self.load_columns(table, cx);
        }
    }

    pub(super) fn script_progress(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let run = self.script.as_ref()?;
        let text = format!("{} \u{b7} {} \u{b7} {}/{}", run.file, run.database, run.done, run.total);
        Some(
            div()
                .debug_selector(|| "db-script".into())
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .border_t_1()
                .border_color(p.border)
                .child(div().flex_1().min_w_0().truncate().text_color(p.fg_secondary).child(text))
                .child(
                    grid::tool_button("db-script-stop", "stop", "Stop", cx)
                        .on_click(cx.listener(|this, _, _, cx| this.stop_script(cx))),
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
    fn the_summary_counts_statements_and_databases() {
        assert_eq!(summary(1, 1), "Script finished: 1 statement on 1 database");
        assert_eq!(summary(12, 3), "Script finished: 12 statements on 3 databases");
    }
}
