//! Code › Generate Missing Actuals… (Kotlin Multiplatform): for the `expect` declaration at the caret, the targets
//! that have no `actual` yet are listed in the edit preview, each as the source set a stub would go to. Applying writes
//! the stubs (new files, or appended to the file of the same name) as one workspace edit that Undo takes back whole.

use crate::editor::DocView;
use crate::editpreview::{self, Handlers, Row, Spec};
use crate::kmp::{self, Dest, Landing};
use crate::prompt::Level;
use crate::workspace::Workspace;
use gpui_kit::*;
use ide_core::{FileEdit, IdeError, LanguageId, Pos, Range, TextEdit, WorkspaceEdit};
use ide_host::ops;
use ide_language::ActualStub;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

actions!(kmp, [GenerateMissingActuals]);

const NOT_EXPECT: &str = "Caret is not on an expect declaration";
static SYNTAX: LazyLock<ide_language::Syntax> = LazyLock::new(ide_language::Syntax::new);
const STALE: &str = "The files changed. Open the preview again.";

/// The stubs for one `expect` declaration and where they would go.
#[derive(Clone, Debug, PartialEq)]
struct Plan {
    stub: ActualStub,
    dests: Vec<Dest>,
    lands: Vec<Landing>,
    from_folders: bool,
    unrecognised: Vec<String>,
    unrecognised_has_actual: bool,
}

#[derive(Clone)]
struct Ctx {
    path: PathBuf,
    module: PathBuf,
    set: String,
    caret: usize,
    models: Vec<ide_build::GradleModel>,
}

fn read_with(overlay: &HashMap<PathBuf, String>, path: &Path) -> Option<String> {
    overlay.get(path).cloned().or_else(|| std::fs::read_to_string(path).ok())
}

/// The unsaved text of the open editors in `module`: it wins over the disk.
fn overlay(ws: &Entity<Workspace>, module: &Path, cx: &App) -> HashMap<PathBuf, String> {
    let tabs = ws.read(cx).editors().read(cx).tabs().to_vec();
    tabs.iter()
        .map(|t| t.read(cx))
        .filter(|v| v.is_dirty() && v.path.starts_with(module))
        .map(|v| (v.path.clone(), v.text(cx)))
        .collect()
}

/// Reads the files, so it runs off the UI thread.
fn plan(ctx: &Ctx, overlay: &HashMap<PathBuf, String>) -> Result<Plan, String> {
    let read = |p: &Path| read_with(overlay, p);
    let text = read(&ctx.path).ok_or("The file is gone")?;
    let lang = LanguageId::new("kotlin");
    let stub = match SYNTAX.kotlin_actual_stub(&lang, &text, ctx.caret) {
        Ok(Some(stub)) => stub,
        Ok(None) => return Err(NOT_EXPECT.into()),
        Err(why) => return Err(format!("Cannot generate actuals: {why}")),
    };
    let modelled = kmp::gradle_input(&ctx.models, &ctx.module, &ctx.set);
    let covered =
        kmp::covered_sets(&ctx.module, &ctx.set, &stub, &read, &SYNTAX, modelled.as_ref().map(|g| g.sets.as_slice()))?;
    let from_folders = modelled.is_none();
    let input = modelled.unwrap_or_else(|| kmp::folder_input(&ctx.module, &ctx.set));
    let mut dests = kmp::needs(&ctx.module, &ctx.set, &covered, &input);
    let unrecognised_has_actual = input.unrecognised.iter().any(|s| covered.contains(s));
    if unrecognised_has_actual {
        dests.iter_mut().for_each(|d| d.checked = false);
    }
    let file_stem = ctx.path.file_stem().and_then(|s| s.to_str()).unwrap_or("Actuals");
    let name = file_stem.split('.').next().unwrap_or(file_stem);
    let lands = dests.iter().map(|d| kmp::landing(&d.dir, &stub.package, name, &d.set, &read)).collect();
    Ok(Plan { stub, dests, lands, from_folders, unrecognised: input.unrecognised, unrecognised_has_actual })
}

impl Plan {
    fn note(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.from_folders {
            parts.push("The Gradle project is not loaded: the list comes from the source set folders.".to_owned());
            if !self.unrecognised.is_empty() {
                parts.push(format!("Not recognised: {}.", self.unrecognised.join(", ")));
            }
            if self.unrecognised_has_actual {
                parts.push("One of them has an actual, so nothing is selected: check which targets it serves.".into());
            }
        }
        if !self.from_folders {
            parts.push(crate::locale::text("The list comes from the last Gradle sync.").to_string());
        }
        parts.extend(self.stub.warning.clone());
        (!parts.is_empty()).then(|| parts.join(" "))
    }

    fn insertion(&self, i: usize) -> Option<(Vec<(Pos, String)>, String)> {
        let existing = match &self.lands[i] {
            Landing::New(_) => None,
            Landing::Append(_, text) => Some(text.as_str()),
            Landing::Blocked(_) => return None,
        };
        Some(kmp::insertion(existing, &self.stub.package, &self.stub.imports, &self.stub.text))
    }

    /// The edit for the chosen destinations. The expect file takes part with an empty edit so that its editor owns the
    /// Undo, as it does for a rename.
    fn edit(&self, expect: &Path, chosen: &[usize]) -> WorkspaceEdit {
        let nothing = TextEdit { range: Range::point(Pos::new(0, 0)), new_text: String::new() };
        let mut files = vec![FileEdit::Edit { path: expect.into(), edits: vec![nothing], version: None }];
        for &i in chosen {
            let Some((inserts, _)) = self.insertion(i) else { continue };
            let edits = inserts.into_iter().map(|(at, new_text)| TextEdit { range: Range::point(at), new_text });
            let path = match &self.lands[i] {
                Landing::New(path) => {
                    files.push(FileEdit::Create { path: path.into(), overwrite: false });
                    path
                }
                Landing::Append(path, _) => path,
                Landing::Blocked(_) => continue,
            };
            files.push(FileEdit::Edit { path: path.into(), edits: edits.collect(), version: None });
        }
        WorkspaceEdit { files, preconditions: Vec::new() }
    }

    fn rows(&self, module: &Path) -> Vec<Row> {
        let mut rows: Vec<Row> = (0..self.dests.len())
            .map(|i| {
                let d = &self.dests[i];
                let (file, how) = match &self.lands[i] {
                    Landing::New(p) => (Some(p), "new file"),
                    Landing::Append(p, _) => (Some(p), "added to the file"),
                    Landing::Blocked(_) => (None, ""),
                };
                let detail = file.map_or(String::new(), |p| {
                    let shown = p.strip_prefix(module).unwrap_or(p);
                    format!("{} ({how})", shown.display())
                });
                Row {
                    label: format!("{} \u{2192} {}", d.set, d.covers.join(", ")),
                    detail,
                    after: self.insertion(i).map(|(_, text)| text).unwrap_or_default(),
                    checked: d.checked,
                    blocked: match &self.lands[i] {
                        Landing::Blocked(why) => Some(why.clone()),
                        _ => None,
                    },
                    ..Row::default()
                }
            })
            .collect();
        settle(&mut rows, &self.dests, &self.lands);
        rows
    }
}

/// A set chosen together with one below it: the lower one is already served ("covered by nativeMain").
fn settle(rows: &mut [Row], dests: &[Dest], lands: &[Landing]) {
    let on: Vec<bool> = rows.iter().map(|r| r.checked).collect();
    for (i, row) in rows.iter_mut().enumerate() {
        let above = (0..dests.len()).find(|&j| j != i && on[j] && dests[i].ancestors.contains(&dests[j].set));
        row.blocked = match (&lands[i], above) {
            (Landing::Blocked(why), _) => Some(why.clone()),
            (_, Some(j)) => Some(format!("covered by {}", dests[j].set)),
            _ => None,
        };
        if row.blocked.is_some() {
            row.checked = false;
        }
    }
}

/// The action: asks the editor's state, then continues outside of its update so the open tabs can be read.
pub fn run(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    let Some(ws) = Workspace::of_window(window, cx) else { return };
    let (path, caret) = (view.path.clone(), view.state.read(cx).cursor());
    let kotlin = view.language == "kotlin";
    window.defer(cx, move |window, cx| start(ws, path, caret, kotlin, window, cx));
}

fn tell(ws: &Entity<Workspace>, level: Level, text: impl Into<String>, cx: &mut App) {
    let text = text.into();
    ws.update(cx, |ws, cx| ws.notify(level, text, cx));
}

fn start(ws: Entity<Workspace>, path: PathBuf, caret: usize, kotlin: bool, window: &mut Window, cx: &mut App) {
    let Some((module, set)) = kmp::source_set(&path).filter(|_| kotlin) else {
        return tell(&ws, Level::Info, NOT_EXPECT, cx);
    };
    let models = ws.read(cx).run_bar().read(cx).run().read(cx).kotlin().to_vec();
    let ctx = Ctx { path, module, set, caret, models };
    let overlay = overlay(&ws, &ctx.module, cx);
    let backend = ws.read(cx).backend().clone();
    let first = ctx.clone();
    let task = backend.call(cx, move |_, _| async move {
        ops::blocking(move || plan(&first, &overlay).map_err(IdeError::invalid)).await
    });
    window
        .spawn(cx, async move |cx| {
            let result = task.await;
            cx.update(|window, cx| show(ws, ctx, result, window, cx)).ok();
        })
        .detach();
}

fn show(ws: Entity<Workspace>, ctx: Ctx, result: Result<Plan, IdeError>, window: &mut Window, cx: &mut App) {
    let first = match result {
        Ok(plan) if !plan.dests.is_empty() => plan,
        Ok(plan) => {
            let name = &plan.stub.name;
            let said = if plan.from_folders {
                let unknown = match plan.unrecognised.as_slice() {
                    [] => String::new(),
                    sets => format!(" Not checked, as not recognised: {}.", sets.join(", ")),
                };
                format!(
                    "No existing source set folder lacks an actual for '{name}'. The Gradle project is not loaded, so targets without a folder were not checked.{unknown}"
                )
            } else {
                crate::locale::message(
                    "Every target has an actual for '{name}', as of the last Gradle sync.",
                    "name",
                    name,
                )
            };
            return tell(&ws, Level::Info, said, cx);
        }
        Err(e) if e.message == NOT_EXPECT => return tell(&ws, Level::Info, NOT_EXPECT, cx),
        Err(e) => return tell(&ws, Level::Error, e.message, cx),
    };
    let spec = Spec {
        title: format!("Generate Missing Actuals for '{}'", first.stub.name),
        note: first.note(),
        action: "Generate".into(),
        extra: None,
        rows: first.rows(&ctx.module),
    };
    let (dests, lands) = (first.dests.clone(), first.lands.clone());
    let backend = ws.read(cx).backend().clone();
    let handlers = Handlers {
        toggled: Some(Box::new(move |rows, _| settle(rows, &dests, &lands))),
        apply: Box::new(move |chosen, _, cx| {
            let overlay = overlay(&ws, &ctx.module, cx);
            let (again, expected, count) = (ctx.clone(), first.clone(), chosen.len());
            let task = backend.call(cx, move |host, w| async move {
                let edit = ops::blocking(move || match plan(&again, &overlay) {
                    Ok(fresh) if fresh == expected => Ok(fresh.edit(&again.path, &chosen)),
                    _ => Err(IdeError::invalid(STALE)),
                })
                .await?;
                let edit = ops::lsp::prepare_workspace_edit(&host, &w, edit).await?;
                ops::lsp::apply_workspace_edit(&host, &w, edit).await
            });
            let ws = ws.clone();
            cx.spawn(async move |cx| {
                let result = task.await.map_err(|e: IdeError| e.message);
                if result.is_ok() {
                    let said = format!("Generated actuals in {count} source sets \u{00b7} Undo restores all files");
                    ws.update(cx, |ws, cx| ws.notify(Level::Info, said, cx));
                }
                result
            })
        }),
        extra: None,
    };
    editpreview::open(spec, handlers, window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn dest(set: &str, ancestors: &[&str]) -> Dest {
        Dest {
            set: set.into(),
            covers: vec![],
            ancestors: ancestors.iter().map(|s| s.to_string()).collect(),
            dir: PathBuf::new(),
            exists: true,
            checked: false,
        }
    }

    #[test]
    fn a_set_below_a_chosen_one_is_covered_by_it() {
        let dests = [dest("nativeMain", &["commonMain"]), dest("iosMain", &["appleMain", "nativeMain"])];
        let lands = [Landing::New("a".into()), Landing::New("b".into())];
        let row = |checked| Row { checked, ..Row::default() };
        let mut rows = [row(true), row(true)];
        settle(&mut rows, &dests, &lands);
        assert_eq!((rows[0].checked, rows[0].blocked.clone()), (true, None));
        assert_eq!((rows[1].checked, rows[1].blocked.clone()), (false, Some("covered by nativeMain".into())));
        rows[0].checked = false;
        settle(&mut rows, &dests, &lands);
        assert_eq!(rows[1].blocked, None);
    }
}
