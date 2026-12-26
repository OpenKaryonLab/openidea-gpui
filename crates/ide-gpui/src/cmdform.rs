//! The inputs a language server's interactive command asks for before it runs (gopls: Implement Interface, Move
//! Declaration, Modify Tags): one question per field, asked again while the server rejects the answer.

use crate::chooser::{Item, Picked};
use crate::lsp::{Provider, Slot};
use crate::prompt::{Choice, Prompt};
use crate::workspace::Workspace;
use futures::channel::oneshot;
use gpui_kit::*;
use ide_host::{Host, ops};
use ide_lsp::types::{CodeAction, CommandForm, EnumQuery, FormAnswer, FormEnumEntry, FormField, FormFieldType};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// A server that keeps asking for the same thing is given up on.
const MAX_ROUNDS: usize = 32;
/// Bits of a file field's `existence` and `type`.
const NEW: u32 = 1;
const REGULAR: u32 = 1;
const MAX_FILES: u32 = 5000;

/// Asks what `action`'s command needs, then runs it. `None`: the command takes no input, or its server has no
/// such protocol, and the action is applied as any other. `Some(false)`: the user gave up.
pub async fn run(
    provider: &Rc<Provider>,
    slot: &Slot,
    state: &Entity<component::input::EditorState>,
    action: &CodeAction,
    window: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Result<Option<bool>> {
    let Some(command) = action.command.clone() else { return Ok(None) };
    let resolve = |answers: Vec<FormAnswer>, cx: &mut AsyncApp| {
        let (command, server) = (command.clone(), action.server);
        cx.update(|cx| {
            let len = state.read(cx).text().len();
            provider.ask(slot, len, cx, move |host, w, request, doc| async move {
                ops::lsp::lsp_resolve_command(&host, &w, request, doc, server, command, answers).await
            })
        })
    };
    let Some(mut form) = resolve(Vec::new(), cx).await? else { return Ok(None) };
    let mut previous: Option<String> = None;
    let mut rounds = 0;
    // The whole form comes back until every answer is valid, the accepted fields included.
    while let Some(field) = next_field(&form) {
        rounds += 1;
        if rounds > MAX_ROUNDS || (previous.as_ref() == Some(&field.id) && field.error.is_none()) {
            let message = crate::locale::text("The language server did not accept the answers").to_string();
            return Err(ide_core::IdeError::internal(message).into());
        }
        let given = form.form_answers.iter().find(|a| a.id == field.id).map(|a| a.value.clone());
        let Some(value) = answer(provider, action, &field, given, window, cx).await? else { return Ok(Some(false)) };
        let mut answers = form.form_answers.clone();
        answers.retain(|a| a.id != field.id);
        answers.push(FormAnswer { id: field.id.clone(), value });
        previous = Some(field.id);
        // The answers survive a server that returns only the fields it still asks for.
        let Some(mut next) = resolve(answers.clone(), cx).await? else { return Ok(Some(false)) };
        for a in answers {
            if !next.form_answers.iter().any(|n| n.id == a.id) {
                next.form_answers.push(a);
            }
        }
        form = next;
    }
    let mut action = action.clone();
    action.command = Some(form.command);
    let answers = form.form_answers;
    let created = cx
        .update(|cx| {
            let len = state.read(cx).text().len();
            provider.ask(slot, len, cx, move |host, w, request, doc| async move {
                ops::lsp::lsp_execute_code_action(&host, &w, request, doc, action, answers).await
            })
        })
        .await?;
    if let Some(path) = created.into_iter().next() {
        window.update(cx, |_, window, cx| {
            if let Some(ws) = Workspace::of_window(window, cx) {
                ws.update(cx, |w, cx| w.open_file(path.0, None, window, cx));
            }
        })?;
    }
    Ok(Some(true))
}

/// The first field the server rejected or has no answer to.
fn next_field(form: &CommandForm) -> Option<FormField> {
    form.form_fields.iter().find(|f| f.error.is_some() || !form.form_answers.iter().any(|a| a.id == f.id)).cloned()
}

/// Sends the answer of a dialog once. A dialog closed without one drops it, which ends the wait with `None`.
#[derive(Clone)]
struct Reply(Rc<Cell<Option<oneshot::Sender<String>>>>);

impl Reply {
    fn new() -> (Self, oneshot::Receiver<String>) {
        let (tx, rx) = oneshot::channel();
        (Self(Rc::new(Cell::new(Some(tx)))), rx)
    }

    fn send(&self, value: String) {
        if let Some(tx) = self.0.take() {
            tx.send(value).ok();
        }
    }
}

/// One answer to `field`, `given` being the rejected one; `None` when the user closes the question.
async fn answer(
    provider: &Rc<Provider>,
    action: &CodeAction,
    field: &FormField,
    given: Option<String>,
    window: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Result<Option<String>> {
    let backend = provider.backend().clone();
    match &field.field_type {
        FormFieldType::String => text(field, given.or_else(|| field.default.clone()), window, cx).await,
        FormFieldType::Enum { entries } => {
            let entries = entries.clone();
            let (reply, rx) = Reply::new();
            let items = entries.iter().map(|e| Item::new(label(e))).collect();
            choose(field, items, false, window, cx, move |picked| {
                if let Picked::Item(i) = picked {
                    reply.send(entries[i].value.clone());
                }
            })?;
            Ok(rx.await.ok())
        }
        FormFieldType::LazyEnum { source, config } => {
            let (doc, server) = (provider.doc(), action.server);
            let (source, config) = (source.clone(), config.clone());
            let fetch = move |query: String, cx: &mut App| {
                let query = EnumQuery { source: source.clone(), config: config.clone(), query };
                let found = backend.call_trusted(cx, move |host: Arc<Host>, w| async move {
                    ops::lsp::lsp_resolve_enum(&host, &w, ide_core::RequestId::next(), doc, server, query).await
                });
                cx.background_spawn(async move {
                    let found = found.await.unwrap_or_default();
                    found.iter().map(|e| (Item::new(label(e)), e.value.clone())).collect()
                })
            };
            let (reply, rx) = Reply::new();
            let (title, hint) = (title(field), crate::locale::text("Type to search"));
            window.update(cx, |_, window, cx| {
                let Some(ws) = Workspace::of_window(window, cx) else { return };
                let chooser = ws.read(cx).chooser().clone();
                let pick = move |picked, _: &mut Window, _: &mut App| {
                    if let Picked::Text(value) = picked {
                        reply.send(value);
                    }
                };
                chooser.update(cx, |c, cx| c.show_fetched(title, hint, fetch, pick, window, cx));
            })?;
            Ok(rx.await.ok())
        }
        // A folder is typed, from the project's root.
        FormFieldType::File { file_type, .. } if file_type & REGULAR == 0 => {
            let root = cx.update(|cx| backend.call(cx, |host, w| async move { Ok(host.project(&w)?.root.clone()) }));
            let root = root.await?;
            let shown = given.as_deref().map(|uri| shown_path(&root, uri));
            Ok(text(field, shown, window, cx).await?.map(|typed| uri(&root, &typed)))
        }
        FormFieldType::File { existence, filters, .. } => {
            let pattern = match filters.as_slice() {
                [] => "*".to_owned(),
                exts => exts.iter().map(|e| format!("*.{}", e.trim_start_matches('.'))).collect::<Vec<_>>().join("||"),
            };
            let files = cx.update(|cx| {
                backend.call(cx, move |host, w| async move {
                    let root = host.project(&w)?.root.clone();
                    let files = ops::nav::scope_files(&host, &w, pattern, MAX_FILES).await?;
                    Ok((root, files.paths.into_iter().map(|p| p.0).collect::<Vec<PathBuf>>()))
                })
            });
            let (root, files) = files.await?;
            let items = files
                .iter()
                .map(|p| {
                    let name = relative(&root, p);
                    Item::new(name.clone()).icon(crate::icons::file_icon_name(&name))
                })
                .collect();
            let (reply, rx) = Reply::new();
            // A file that need not exist yet is typed, from the project's root.
            choose(field, items, existence & NEW != 0, window, cx, move |picked| match picked {
                Picked::Item(i) => reply.send(ide_lsp::path_to_uri_string(&files[i])),
                Picked::Text(typed) => reply.send(uri(&root, &typed)),
                Picked::Many(_) | Picked::Keys(_) => {}
            })?;
            Ok(rx.await.ok())
        }
    }
}

fn label(e: &FormEnumEntry) -> String {
    if e.description.is_empty() { e.value.clone() } else { e.description.clone() }
}

fn title(field: &FormField) -> String {
    match &field.error {
        Some(error) => format!("{} \u{2014} {error}", field.description),
        None => field.description.clone(),
    }
}

fn relative(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

fn shown_path(root: &Path, uri: &str) -> String {
    ide_lsp::uri_to_path(uri).map_or_else(|| uri.to_owned(), |p| relative(root, &p))
}

/// The document URI of a typed path; one that is a file URI already stays.
fn uri(root: &Path, typed: &str) -> String {
    let typed = typed.trim();
    if typed.starts_with("file:") { typed.to_owned() } else { ide_lsp::path_to_uri_string(&root.join(typed)) }
}

fn choose(
    field: &FormField,
    items: Vec<Item>,
    free_text: bool,
    window: AnyWindowHandle,
    cx: &mut AsyncApp,
    pick: impl Fn(Picked) + 'static,
) -> Result<()> {
    let title = title(field);
    let hint = match free_text {
        true => crate::locale::text("Choose a file, or type the path of a new one"),
        false => SharedString::default(),
    };
    window.update(cx, |_, window, cx| {
        let Some(ws) = Workspace::of_window(window, cx) else { return };
        let chooser = ws.read(cx).chooser().clone();
        chooser.update(cx, |c, cx| c.show(title, hint, items, free_text, move |p, _, _| pick(p), window, cx));
    })
}

/// A text answer; a required one left empty is asked again.
async fn text(
    field: &FormField,
    initial: Option<String>,
    window: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Result<Option<String>> {
    let mut body = field.error.clone().unwrap_or_default();
    let mut input = initial.unwrap_or_default();
    loop {
        let (reply, rx) = Reply::new();
        let prompt = Prompt {
            title: field.description.clone(),
            body: body.clone(),
            input: Some(input),
            choices: vec![
                Choice::new("OK", move |text, _, _| reply.send(text.unwrap_or_default())).primary(),
                Choice::cancel(),
            ],
        };
        window.update(cx, |_, window, cx| {
            if let Some(ws) = Workspace::of_window(window, cx) {
                let overlay = ws.read(cx).overlay().clone();
                overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
            }
        })?;
        let Ok(value) = rx.await else { return Ok(None) };
        if !field.required || !value.trim().is_empty() {
            return Ok(Some(value));
        }
        body = crate::locale::text("Value must not be empty").to_string();
        input = String::new();
    }
}
