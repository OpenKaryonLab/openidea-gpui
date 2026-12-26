//! PyCharm's External Documentation (Shift+F1) of a Python name, and the statement that imports it, which Quick
//! Documentation shows. The analysis is `ide_language`'s.

use crate::backend::{Backend, read_text};
use crate::editor::DocView;
use crate::prompt::Level;
use gpui_kit::*;
use ide_core::{DocId, IdeResult};
use ide_host::Host;
use ide_language::PythonImport;
use std::path::PathBuf;

/// The name at the caret of an open Python file.
pub struct Asked {
    pub doc: DocId,
    pub path: PathBuf,
    pub text: gpui_kit::component::input::Rope,
    pub caret: usize,
}

/// The web page that documents the name.
pub fn page(host: &Host, window: &str, asked: &Asked) -> Option<String> {
    let mappings = host.project(window).ok()?.settings.effective().languages.python.external_docs;
    host.syntax().python_doc_url_at(&asked.text.to_string(), asked.caret, &mappings)
}

/// The hover answer with the sections of its docstring as headings and lists, and Sphinx roles as links.
pub fn docstring(markdown: &str, backend: &Backend, _: &App) -> String {
    let mappings = backend.effective().languages.python.external_docs;
    let style = ide_language::DocstringStyle {
        heading: &|heading| crate::locale::text(heading).to_string(),
        page: &|name| ide_language::python_doc_url(name, &mappings),
    };
    ide_language::python_docstring(markdown, &style)
}

/// `from module import name` for a function, class or variable of a module.
pub async fn import_statement(host: &Host, window: &str, asked: &Asked) -> IdeResult<Option<String>> {
    use ide_lsp::types::GotoKind;
    let at = crate::lsp::pos_at(&asked.text, asked.caret);
    let found = ide_host::ops::lsp::lsp_goto(host, window, asked.doc, at, GotoKind::Definition).await?;
    let Some(place) = found.into_iter().next() else { return Ok(None) };
    let path = place.path.to_path_buf();
    // As the server sees it: with the unsaved changes of an open file.
    let documents = &host.project(window)?.documents;
    let declared = match documents.by_path(&path) {
        Some(doc) => documents.snapshot(doc)?.text.to_string(),
        None => read_text(host, &path)?,
    };
    let rope = gpui_kit::component::input::Rope::from(declared.as_str());
    let start = crate::lsp::offset_of(&rope, place.range.start);
    let line = place.range.start.line as usize;
    let col = start - declared[..start].rfind('\n').map_or(0, |i| i + 1);
    let own = path == asked.path;
    match ide_language::python_import_of(&asked.text.to_string(), asked.caret, (&declared, line, col), own) {
        Some(PythonImport::Statement(statement)) => Ok(Some(statement)),
        Some(PythonImport::From { name }) => {
            let module = ide_host::ops::nav::nav_python_module(host, window, path.into()).await?;
            Ok(module.map(|module| format!("from {module} import {name}")))
        }
        None => Ok(None),
    }
}

/// Opens the page of the name at the caret in the browser.
pub fn open_external(view: &mut DocView, cx: &mut Context<DocView>) {
    if view.language != "python" {
        return view.say(Level::Info, crate::locale::text("No external documentation found").to_string(), cx);
    }
    let asked = view.asked_python(cx);
    let backend: &Backend = &view.backend;
    let task = backend.call(cx, move |host, w| async move { Ok(page(&host, &w, &asked)) });
    cx.spawn(async move |view, cx| {
        let url = task.await.ok().flatten();
        view.update(cx, |view, cx| match url {
            Some(url) => cx.open_url(&url),
            None => view.say(Level::Info, crate::locale::text("No external documentation found").to_string(), cx),
        })
        .ok();
    })
    .detach();
}
