//! Refactor › Move › Move to File of vtsls: the command needs a target, chosen from tsserver's
//! suggestions and the project's other files of the same language (`typescriptCommands.ts`).

use crate::chooser::{Item, Picked};
use crate::lsp::{Provider, Slot};
use gpui_kit::*;
use ide_lsp::types::Command;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub const COMMAND: &str = "_typescript.moveToFileRefactoring";

/// The Move to File command of an action while it still lacks its target (`[action, uri, range]`).
pub fn needs_target(command: Option<&Command>) -> Option<Command> {
    command.filter(|c| c.command == COMMAND && c.arguments.len() == 3).cloned()
}

const TS: &[&str] = &["ts", "tsx", "mts", "cts"];
const JS: &[&str] = &["js", "jsx", "mjs", "cjs"];

/// The extensions a declaration of `file` can move to: TypeScript to TypeScript, JavaScript to JavaScript.
fn family(file: &Path) -> &'static [&'static str] {
    match file.extension().and_then(|e| e.to_str()) {
        Some(ext) if JS.contains(&ext) => JS,
        _ => TS,
    }
}

/// The project-files pattern for [`family`].
pub fn pattern(file: &Path) -> String {
    family(file).iter().map(|e| format!("*.{e}")).collect::<Vec<_>>().join("||")
}

fn is_target(path: &Path, from: &Path, exts: &[&str]) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let declarations = [".d.ts", ".d.mts", ".d.cts"].iter().any(|d| name.ends_with(d));
    path != from && !declarations && path.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.contains(&e))
}

/// The chooser's rows: tsserver's suggestions first, then the rest of the project's files; never `from` itself.
/// Labels are relative to `root` with `/`.
pub fn rows(root: &Path, from: &Path, suggested: &[PathBuf], project: &[PathBuf]) -> (Vec<Item>, Vec<PathBuf>) {
    let exts = family(from);
    let mut paths: Vec<(PathBuf, &str)> = Vec::new();
    let mut seen = HashSet::new();
    for (list, section) in [(suggested, "Suggested"), (project, "Project Files")] {
        let mut more: Vec<_> =
            list.iter().filter(|p| is_target(p, from, exts) && seen.insert(*p)).map(|p| (p.clone(), section)).collect();
        if section != "Suggested" {
            more.sort();
        }
        paths.extend(more);
    }
    let label = |p: &Path| {
        let rel = p.strip_prefix(root).unwrap_or(p);
        rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
    };
    let items = paths
        .iter()
        .map(|(p, section)| {
            let name = label(p);
            Item::new(name.clone()).icon(crate::icons::file_icon_name(&name)).section(*section)
        })
        .collect();
    (items, paths.into_iter().map(|(p, _)| p).collect())
}

/// Asks where `command` moves to, then runs it with the picked file: one workspace edit, undone at once.
pub fn choose(provider: Rc<Provider>, slot: Slot, len: usize, command: Command, window: &mut Window, cx: &mut App) {
    let asked = command.clone();
    let ask = provider.ask(&slot, len, cx, move |host, w, request, doc| async move {
        use ide_host::ops;
        let from = ops::doc::doc_snapshot(&host, &w, doc).await?.path.0;
        let root = host.project(&w)?.root.clone();
        // No suggestions is still a choice: the project's files remain.
        let suggested: Vec<PathBuf> = ops::lsp::lsp_move_to_file_targets(&host, &w, request, doc, asked)
            .await
            .map(|t| t.into_iter().map(|p| p.0).collect())
            .unwrap_or_default();
        let files = ops::nav::scope_files(&host, &w, pattern(&from), 5000).await?;
        let project: Vec<PathBuf> = files.paths.into_iter().map(|p| p.0).collect();
        Ok(rows(&root, &from, &suggested, &project))
    });
    window
        .spawn(cx, async move |cx| {
            let Ok((items, paths)) = ask.await else { return };
            cx.update(|window, cx| {
                let Some(ws) = crate::workspace::Workspace::of_window(window, cx) else { return };
                let chooser = ws.read(cx).chooser().clone();
                chooser.update(cx, |c, cx| {
                    c.show(
                        "Move to File",
                        "Target file",
                        items,
                        false,
                        move |picked, _, cx| {
                            let Picked::Item(i) = picked else { return };
                            let mut moving = command.clone();
                            moving.arguments.push(serde_json::json!(paths[i]));
                            let Some(view) = provider.view().upgrade() else { return };
                            let len = view.read(cx).state.read(cx).text().len();
                            let run = provider.ask(&slot, len, cx, move |host, w, _, doc| async move {
                                ide_host::ops::lsp::lsp_execute_command(&host, &w, doc, moving).await
                            });
                            run.detach_and_log_err(cx);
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

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn suggestions_come_first_then_the_other_files_of_the_language() {
        let root = Path::new("/p");
        let from = root.join("src/money.ts");
        let suggested = [root.join("src/index.ts"), root.join("src/cart.ts"), root.join("src/index.ts")];
        let project = [
            root.join("src/cart.ts"),
            root.join("src/money.ts"),
            root.join("tests/cart.test.ts"),
            root.join("src/view.tsx"),
            root.join("src/view.tsx"),
            root.join("src/types.d.ts"),
            root.join("src/legacy.js"),
        ];
        let (items, paths) = rows(root, &from, &suggested, &project);
        let labels: Vec<_> = items.iter().map(|i| (i.label.as_str(), i.section.as_deref().unwrap())).collect();
        assert_eq!(
            labels,
            [
                ("src/index.ts", "Suggested"),
                ("src/cart.ts", "Suggested"),
                ("src/view.tsx", "Project Files"),
                ("tests/cart.test.ts", "Project Files"),
            ]
        );
        assert_eq!(paths[1], root.join("src/cart.ts"));
        // JavaScript moves to JavaScript.
        let (items, _) = rows(root, &root.join("src/a.jsx"), &[], &project);
        assert_eq!(items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["src/legacy.js"]);
        assert_eq!(pattern(&from), "*.ts||*.tsx||*.mts||*.cts");
    }

    #[test]
    fn only_the_move_without_a_target_asks_for_one() {
        let command = |n: usize| Command {
            title: "Move to file".into(),
            command: COMMAND.into(),
            arguments: vec![serde_json::Value::Null; n],
        };
        assert!(needs_target(Some(&command(3))).is_some());
        assert!(needs_target(Some(&command(4))).is_none() && needs_target(None).is_none());
        let other = Command { command: "_typescript.applyRefactoring".into(), ..command(3) };
        assert!(needs_target(Some(&other)).is_none());
    }
}
