//! Open in Go Playground: uploads the selected Go code, or the whole file, to go.dev/play after asking, and opens the
//! snippet's page.

use crate::backend::Backend;
use crate::prompt::{Choice, Level, Overlay, Prompt};
use gpui_kit::*;
use std::path::PathBuf;

gpui_kit::actions!(go, [OpenInGoPlayground]);

/// The code to share: a file's text with its name, or the selection of an editor.
pub struct Snippet {
    pub text: String,
    pub file: Option<String>,
}

/// The selections of `view`, else its whole text, unsaved edits included.
pub fn snippet_of(view: &crate::editor::DocView, cx: &App) -> Snippet {
    let state = view.state.read(cx);
    let text = state.text().to_string();
    let mut ranges: Vec<_> = crate::actions::selections(state)
        .into_iter()
        .map(|s| s.anchor.min(s.head)..s.anchor.max(s.head))
        .filter(|r| !r.is_empty())
        .collect();
    ranges.sort_by_key(|r| r.start);
    if ranges.is_empty() {
        return Snippet { text, file: view.path.file_name().map(|n| n.to_string_lossy().into_owned()) };
    }
    let parts: Vec<&str> = ranges.into_iter().map(|r| &text[r]).collect();
    Snippet { text: parts.join("\n"), file: None }
}

/// Asks before the code of `snippet` leaves the IDE: anyone with the link can read it.
pub fn share(backend: &Backend, snippet: Snippet, overlay: &Entity<Overlay>, window: &mut Window, cx: &mut App) {
    if snippet.text.trim().is_empty() {
        let text = crate::locale::text("No code to share in the Go Playground");
        return overlay.update(cx, |o, cx| o.notify(Level::Warning, text.to_string(), cx));
    }
    let body = match &snippet.file {
        Some(name) => crate::locale::message(
            "'{name}' will be uploaded to go.dev/play. Anyone with the link can read it.",
            "name",
            name,
        ),
        None => {
            crate::locale::text("The selected code will be uploaded to go.dev/play. Anyone with the link can read it.")
                .into()
        }
    };
    let (backend, text, target) = (backend.clone(), snippet.text, overlay.clone());
    let prompt = Prompt {
        title: crate::locale::text("Share in Go Playground").into(),
        body,
        input: None,
        choices: vec![
            Choice::new("Share", move |_, _, cx: &mut App| upload(&backend, text, target, cx)).primary(),
            Choice::cancel(),
        ],
    };
    overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
}

fn upload(backend: &Backend, text: String, overlay: Entity<Overlay>, cx: &mut App) {
    let task = backend.call(cx, move |_, _| ide_host::ops::go_playground::go_playground_share(text));
    cx.spawn(async move |cx| {
        let shared = task.await;
        cx.update(|cx| {
            overlay.update(cx, |o, cx| match shared {
                Ok(url) => {
                    let (open, copy) = (url.clone(), url.clone());
                    let actions: Vec<(&'static str, crate::prompt::NoticeAction)> = vec![
                        ("Open in Browser", std::rc::Rc::new(move |_, cx: &mut App| cx.open_url(&open))),
                        (
                            "Copy URL",
                            std::rc::Rc::new(move |_, cx: &mut App| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                            }),
                        ),
                    ];
                    let text = crate::locale::message("Shared in the Go Playground: {url}", "url", &url);
                    o.notify_with(Level::Info, text, actions, cx);
                    cx.open_url(&url);
                }
                Err(e) => {
                    let text = crate::locale::message(
                        "Couldn't share the code in the Go Playground: {error}",
                        "error",
                        &e.to_string(),
                    );
                    o.notify(Level::Error, text, cx)
                }
            })
        });
    })
    .detach();
}

/// Whether `path` is Go code, which the Project view's Open In offers to share.
pub fn applies(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|e| e == "go")
}

/// Shares the file at `path`: the text on disk, or the one of an open editor.
pub fn share_file(backend: &Backend, path: PathBuf, overlay: Entity<Overlay>, window: &mut Window, cx: &mut App) {
    let file = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let read = backend.call(cx, move |host, w| async move {
        let documents = &host.project(&w)?.documents;
        match documents.by_path(&path) {
            Some(doc) => Ok(documents.snapshot(doc)?.text.to_string()),
            None => crate::backend::read_text(&host, &path),
        }
    });
    let backend = backend.clone();
    window
        .spawn(cx, async move |cx| {
            let text = read.await;
            cx.update(|window, cx| match text {
                Ok(text) => share(&backend, Snippet { text, file }, &overlay, window, cx),
                Err(e) => overlay.update(cx, |o, cx| o.notify(Level::Error, e.to_string(), cx)),
            })
            .ok();
        })
        .detach();
}
