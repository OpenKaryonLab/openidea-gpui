//! Code › Generate TypeScript Client: previews a typed TypeScript function for the Spring handler at the caret of a
//! Kotlin controller, with the interfaces of the DTOs it uses. Nothing runs and no request is sent; the handler and the
//! DTOs are read from the project's Kotlin files. The preview lists what cannot be typed first; Copy puts the checked
//! pieces on the clipboard, and Insert appends them to a project `.ts` file (new or existing) as one undoable edit,
//! never replacing existing text.

use crate::editor::DocView;
use crate::editpreview::{self, Handlers, Row, Spec};
use crate::prompt::{Choice, Level, Prompt};
use gpui_kit::*;
use ide_core::Pos;
use ide_host::ops::syntax::KotlinTsPreview;
use ide_language::{TsItemKind, TsItemState, TsPlanItem, insertion_text};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

gpui_kit::actions!(kotlin, [GenerateTypeScriptClient]);

const BLOCKED: &str = "Fix the problems listed first";

/// The destination offered for a controller: `src/api/OrderClient.ts` for `OrderController.kt`.
fn suggestion(controller: &Path) -> String {
    let stem = controller.file_stem().and_then(|s| s.to_str()).unwrap_or("api");
    let stem = stem.strip_suffix("Controller").filter(|s| !s.is_empty()).unwrap_or(stem);
    format!("src/api/{stem}Client.ts")
}

fn row(label: String, detail: String, after: String) -> Row {
    Row { label, detail, before: String::new(), after, checked: false, blocked: None, fixed: false }
}

fn kind_label(item: &TsPlanItem) -> String {
    match item.kind {
        TsItemKind::Function => format!("function {}", item.name),
        _ if item.text.starts_with("export type") => format!("type {}", item.name),
        _ => format!("interface {}", item.name),
    }
}

/// The rows of the preview, and for each the name of the piece it stands for: problems first, then the function,
/// the interfaces and `Transport`.
fn rows(preview: &KotlinTsPreview) -> (Vec<Row>, Vec<Option<String>>) {
    let stop = refusal(preview);
    let place = preview
        .destination
        .as_ref()
        .map(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
        .unwrap_or_default();
    let (mut rows, mut names) = (Vec::new(), Vec::new());
    for problem in &preview.client.problems {
        let mut r = row(format!("Problem: {problem}"), String::new(), String::new());
        r.fixed = true;
        rows.push(r);
        names.push(None);
    }
    let of = |kind: TsItemKind| preview.items.iter().filter(move |i| i.kind == kind);
    for item in of(TsItemKind::Function).chain(of(TsItemKind::Interface)).chain(of(TsItemKind::Transport)) {
        let mut r = row(kind_label(item), place.clone(), item.text.clone());
        match &item.state {
            TsItemState::New if item.kind == TsItemKind::Function => {
                r.checked = stop.is_none();
                r.blocked = stop.clone();
            }
            // What the function needs is written with it.
            TsItemState::New => r.fixed = true,
            TsItemState::Reused => {
                r.fixed = true;
                r.detail = if place.is_empty() { String::new() } else { format!("Already in {place}") };
            }
            TsItemState::Conflict(why) => r.blocked = Some(why.clone()),
        }
        rows.push(r);
        names.push(Some(item.name.clone()));
    }
    (rows, names)
}

/// The names to write: the checked rows, and the interfaces and `Transport` the function needs.
fn included(preview: &KotlinTsPreview, names: &[Option<String>], checked: &[bool]) -> Vec<String> {
    let mut out: Vec<String> = names.iter().zip(checked).filter(|(_, c)| **c).filter_map(|(n, _)| n.clone()).collect();
    out.extend(preview.items.iter().filter(|i| i.kind != TsItemKind::Function).map(|i| i.name.clone()));
    out
}

fn refusal(preview: &KotlinTsPreview) -> Option<String> {
    if !preview.client.problems.is_empty() {
        return Some(BLOCKED.to_owned());
    }
    preview.items.iter().find_map(|i| match &i.state {
        TsItemState::Conflict(why) => Some(why.clone()),
        _ => None,
    })
}

impl DocView {
    /// Code › Generate TypeScript Client: checks the caret is in a handler (else says why not), then asks where the
    /// client should go.
    pub(crate) fn generate_ts_client(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.language != "kotlin" {
            return;
        }
        let at = {
            let state = self.state.read(cx);
            crate::lsp::pos_at(state.text(), state.cursor())
        };
        let path = self.path.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            ide_host::ops::syntax::syntax_kotlin_ts_client(&host, &w, path, at, None).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = task.await;
            this.update_in(cx, |this, window, cx| match done {
                Ok(_) => this.ask_ts_destination(at, window, cx),
                Err(e) => this.say(Level::Warning, format!("Cannot generate a TypeScript client: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    /// The file to insert into (empty: only preview and copy), then the preview.
    fn ask_ts_destination(&mut self, at: Pos, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let prompt = Prompt {
            title: "Generate TypeScript Client".into(),
            body: "The file of the project to add the client to, an existing one or a new one. Leave it empty to only preview and copy.".into(),
            input: Some(suggestion(&self.path)),
            choices: vec![
                Choice::new("Preview", move |input, window, cx| {
                    let destination = input.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).map(PathBuf::from);
                    view.update(cx, |this, cx| this.preview_ts_client(at, destination, window, cx))
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn preview_ts_client(
        &mut self,
        at: Pos,
        destination: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = self.path.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            ide_host::ops::syntax::syntax_kotlin_ts_client(&host, &w, path, at, destination).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = task.await;
            this.update_in(cx, |this, window, cx| match done {
                Ok(preview) => {
                    let view = cx.entity();
                    open_preview(view, at, preview, window, cx);
                }
                Err(e) => this.say(Level::Warning, format!("Cannot generate a TypeScript client: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }
}

fn open_preview(view: Entity<DocView>, at: Pos, preview: KotlinTsPreview, window: &mut Window, cx: &mut App) {
    let (rows, names) = rows(&preview);
    let destination = preview.destination.clone().map(PathBuf::from);
    let checked = Rc::new(RefCell::new(rows.iter().map(|r| r.checked).collect::<Vec<_>>()));
    let notes = preview.client.notes.join("\n");
    let spec = Spec {
        title: format!("TypeScript client for {}", preview.client.route),
        note: (!notes.is_empty()).then_some(notes),
        action: if destination.is_some() { "Insert".into() } else { "Insert Into File…".into() },
        extra: Some("Copy".into()),
        rows,
    };
    let preview = Rc::new(preview);
    let names = Rc::new(names);
    let apply = {
        let (view, preview, names, destination) = (view.clone(), preview.clone(), names.clone(), destination.clone());
        Box::new(move |picked: Vec<usize>, window: &mut Window, cx: &mut App| {
            if let Some(why) = refusal(&preview) {
                return Task::ready(Err(why));
            }
            let Some(destination) = destination.clone() else {
                let view = view.clone();
                window.defer(cx, move |window, cx| view.update(cx, |this, cx| this.ask_ts_destination(at, window, cx)));
                return Task::ready(Ok(()));
            };
            let mut flags = vec![false; names.len()];
            for i in picked {
                flags[i] = true;
            }
            let include = included(&preview, &names, &flags);
            let (client, file) = (preview.client.clone(), destination.clone());
            let backend = view.read(cx).backend.clone();
            let task = backend.call(cx, move |host, w| async move {
                let edit = ide_host::ops::syntax::syntax_kotlin_ts_insert(&host, &w, client, file, include).await?;
                ide_host::ops::lsp::apply_workspace_edit(&host, &w, edit).await
            });
            let (view, route) = (view.clone(), preview.client.route.clone());
            cx.spawn(async move |cx| {
                task.await.map_err(|e| e.message)?;
                let place = destination.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                view.update(cx, |this, cx| {
                    this.say(Level::Info, format!("Added the TypeScript client for {route} to {place}"), cx)
                })
                .ok();
                Ok::<(), String>(())
            })
        }) as Box<dyn Fn(Vec<usize>, &mut Window, &mut App) -> Task<Result<(), String>>>
    };
    let toggled = {
        let checked = checked.clone();
        Box::new(move |rows: &mut Vec<Row>, _: usize| *checked.borrow_mut() = rows.iter().map(|r| r.checked).collect())
            as Box<dyn Fn(&mut Vec<Row>, usize)>
    };
    let copy = {
        let (view, preview, names) = (view.clone(), preview.clone(), names.clone());
        Box::new(move |_: &mut Window, cx: &mut App| {
            let picked = included(&preview, &names, &checked.borrow());
            let text = match refusal(&preview) {
                Some(why) => Err(why),
                None => insertion_text(&preview.items, &picked),
            };
            match text {
                Ok(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    view.update(cx, |this, cx| this.say(Level::Info, "Copied the TypeScript client".into(), cx));
                }
                Err(why) => {
                    view.update(cx, |this, cx| this.say(Level::Warning, format!("Nothing copied: {why}"), cx));
                }
            }
        }) as Box<dyn Fn(&mut Window, &mut App)>
    };
    editpreview::open(spec, Handlers { toggled: Some(toggled), apply, extra: Some(copy) }, window, cx);
}
