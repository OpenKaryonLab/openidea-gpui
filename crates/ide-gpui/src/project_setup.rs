//! A read-only inventory. Each change opens its existing review step.
use crate::{
    chooser::{Item, Picked},
    prompt::Level,
    workspace::Workspace,
};
use gpui_kit::*;
use std::path::{Path, PathBuf};

actions!(project_setup, [ProjectSetup]);

fn notebooks(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut todo = vec![root.to_owned()];
    let mut remaining = 2048;
    while let Some(dir) = todo.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            if remaining == 0 || files.len() >= 40 {
                break;
            }
            remaining -= 1;
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_file() && crate::notebook::is_notebook(&path) {
                files.push(path)
            } else if kind.is_dir()
                && !entry.file_name().to_string_lossy().starts_with('.')
                && !matches!(
                    entry.file_name().to_str(),
                    Some("target" | "node_modules" | "venv" | "build" | "__pycache__")
                )
            {
                todo.push(path);
            }
        }
        if remaining == 0 || files.len() >= 40 {
            break;
        }
    }
    files.sort();
    files
}

enum Step {
    Study,
    Python,
    Runs,
    Database,
    Settings,
    Book(PathBuf),
}

impl Workspace {
    pub fn project_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project().filter(|p| p.trusted) else { return };
        if self.backend.host.remote_link().is_some() {
            return self
                .overlay()
                .update(cx, |o, cx| o.notify(Level::Info, "Open a local project to review project files", cx));
        }
        let root = project.root.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let here = host.project_root(&w)?;
            let runs = ide_host::ops::run::run_import_sources(&host, &w).await?;
            let sources = crate::db::DatabasePanel::idea_candidates(&host, &w, &here).await?;
            let books = host.blocking(move || Ok(notebooks(&here))).await?;
            Ok((runs.contains(&ide_run::import::RunImportSource::Jetbrains), books, sources))
        });
        cx.spawn_in(window, async move |this, cx| {
            let found = task.await;
            this.update_in(cx, |ws, window, cx| {
                if !ws.project().is_some_and(|p| p.trusted && p.root == root) {
                    return;
                }
                let (runs, books, sources) = match found {
                    Ok(v) => v,
                    Err(e) => return ws.overlay().update(cx, |o, cx| o.notify(Level::Error, e.message, cx)),
                };
                let status = ws.status_bar().read(cx).interpreters().read(cx).status();
                let sdk = status
                    .and_then(|s| s.python.as_ref())
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "Select interpreter".into());
                let mut rows = vec![(Item::new("Python interpreter").detail(sdk), Step::Python)];
                if runs {
                    rows.push((Item::new("Review run configurations").detail(".run / .idea"), Step::Runs))
                }
                let label = if sources.is_some() { "Data sources · .idea/dataSources.xml" } else { "Data sources" };
                let sources = sources.unwrap_or_default();
                let detail = if sources.is_empty() {
                    "Open Database".to_owned()
                } else {
                    format!(
                        "Review {} · {}",
                        sources.len(),
                        sources.iter().take(4).map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")
                    )
                };
                rows.push((Item::new(label).detail(detail), Step::Database));
                rows.push((Item::new("Preview JetBrains settings").detail("settings.zip"), Step::Settings));
                rows.push((Item::new("Scientific study").detail("Blank project or example files"), Step::Study));
                for path in books {
                    rows.push((
                        Item::new(path.strip_prefix(&root).unwrap_or(&path).display().to_string()).detail("Notebook"),
                        Step::Book(path),
                    ));
                }
                let (items, steps): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
                let weak = cx.weak_entity();
                ws.chooser().update(cx, |c, cx| {
                    c.show(
                        "Project Structure and Setup",
                        "Review a project item",
                        items,
                        false,
                        move |p, window, cx| {
                            let Picked::Item(i) = p else { return };
                            weak.update(cx, |ws, cx| {
                                if !ws.project().is_some_and(|p| p.trusted && p.root == root) {
                                    return;
                                }
                                match &steps[i] {
                                    Step::Study => ws.new_study(window, cx),
                                    Step::Python => {
                                        window.dispatch_action(Box::new(crate::python::ConfigurePythonInterpreter), cx)
                                    }
                                    Step::Runs => window.dispatch_action(Box::new(crate::menus::ImportIdeaRuns), cx),
                                    Step::Database => {
                                        let db = ws.database_panel();
                                        let chooser = ws.chooser().clone();
                                        if sources.is_empty() {
                                            ws.open_tool(crate::workspace::ToolId::Database, window, cx)
                                        } else {
                                            db.update(cx, |d, cx| d.pick_sources(&chooser, sources.clone(), window, cx))
                                        }
                                    }
                                    Step::Settings => {
                                        window.dispatch_action(Box::new(crate::menus::ImportJetBrainsSettings), cx)
                                    }
                                    Step::Book(path) => ws.open_file(path.clone(), None, window, cx),
                                }
                            })
                            .ok();
                        },
                        window,
                        cx,
                    )
                });
            })
            .ok();
        })
        .detach();
    }
}
