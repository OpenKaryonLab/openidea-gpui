//! The context actions that do more than edit the text: Explain Shell, Go's struct layout and Inject Language; and the
//! titles of those that quote the code. `intentions.rs` lists them with the others.

use crate::editor::DocView;
use crate::prompt::{Choice, Level, Prompt};
use crate::pyintent::stamp;
use gpui_kit::*;
use ide_core::{IdeError, IdeResult, LanguageId, Pos, RequestId};
use ide_language::{FieldOrder, FieldOrderUse};
use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;

/// The "language" of the actions in a Cargo.toml.
pub const CARGO: &str = "cargo";

pub fn supported(language: &str) -> bool {
    matches!(language, "go" | "shellscript") || ide_language::takes_language_comments(language)
}

/// `title` in the interface language; the catalog has `'{0}'` and `'{1}'` for what a title quotes of the code.
pub fn title(title: &str) -> String {
    let whole = crate::locale::text(title);
    if *whole != *title {
        return whole.to_string();
    }
    let mut parts = title.split('\'');
    let mut source = parts.next().unwrap_or_default().to_owned();
    let mut values = Vec::new();
    while let (Some(value), Some(rest)) = (parts.next(), parts.next()) {
        source += &format!("'{{{}}}'{rest}", values.len());
        values.push(value);
    }
    if *crate::locale::text(&source) == *source {
        return title.to_owned();
    }
    let names: Vec<String> = (0..values.len()).map(|i| i.to_string()).collect();
    let named: Vec<(&str, &str)> = names.iter().map(String::as_str).zip(values).collect();
    crate::locale::messages(&source, &named)
}

/// What an action that does more than edit the text carries to [`perform`].
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Special {
    /// Opens explainshell.com with this command.
    ExplainShell(String),
    /// Reorders the fields of the Go struct at this offset once no usage depends on their order.
    StructLayout { at: usize, stamp: u64, name: String, before: u64, after: u64 },
    /// Asks for the language of the string at the caret.
    InjectLanguage,
}

pub fn find(host: &ide_host::Host, language: &LanguageId, text: &str, range: Range<usize>) -> Vec<Special> {
    let caret = range.is_empty().then_some(range.start);
    let own = match language.as_str() {
        "shellscript" => host.syntax().shell_command(language, text, range).map(Special::ExplainShell),
        "go" => caret.and_then(|at| {
            let fix = host.syntax().go_struct_layout(text, at)?;
            let ide_language::StructLayout { name, before, after, .. } = fix;
            Some(Special::StructLayout { at, stamp: stamp(text), name, before, after })
        }),
        _ => None,
    };
    let inject = caret.filter(|at| host.syntax().inject_language(language, text, *at, "SQL").is_some());
    own.into_iter().chain(inject.map(|_| Special::InjectLanguage)).collect()
}

/// The entry of the menu; call it on the UI thread, which knows the interface language.
pub fn action(what: Special) -> lsp_types::CodeAction {
    lsp_types::CodeAction {
        title: match &what {
            Special::ExplainShell(_) => crate::locale::text("Explain shell").to_string(),
            Special::StructLayout { name, before, after, .. } => crate::locale::messages(
                "Update struct '{name}' layout ({before} \u{2192} {after} bytes)",
                &[("name", name), ("before", &before.to_string()), ("after", &after.to_string())],
            ),
            Special::InjectLanguage => crate::locale::text("Inject language…").to_string(),
        },
        kind: Some(lsp_types::CodeActionKind::REFACTOR_REWRITE),
        data: serde_json::to_value(what).ok(),
        ..Default::default()
    }
}

/// Runs `action` when it is one of these; `false` for an edit.
pub fn perform(view: &WeakEntity<DocView>, action: &lsp_types::CodeAction, window: &mut Window, cx: &mut App) -> bool {
    let what = action.data.clone().and_then(|data| serde_json::from_value(data).ok());
    let Some(what) = what else { return false };
    let view = view.clone();
    // The kit calls this inside the editor state's update.
    window.defer(cx, move |window, cx| {
        view.update(cx, |view, cx| match what {
            Special::ExplainShell(command) => explain_shell(view, command, window, cx),
            Special::StructLayout { at, stamp: asked, .. } => {
                if stamp(&view.text(cx)) == asked {
                    update_layout(view, at, window, cx);
                }
            }
            Special::InjectLanguage => crate::langcomments::choose(window, cx),
        })
        .ok();
    });
    true
}

/// Asks before the command leaves the IDE, then opens its explanation in the browser.
fn explain_shell(view: &mut DocView, command: String, window: &mut Window, cx: &mut Context<DocView>) {
    let mut url = String::from("https://explainshell.com/explain?cmd=");
    for byte in command.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => url.push(byte as char),
            _ => url += &format!("%{byte:02X}"),
        }
    }
    let prompt = Prompt {
        title: crate::locale::text("Explain shell").into(),
        body: crate::locale::message("This command will be sent to explainshell.com: {command}", "command", &command),
        input: None,
        choices: vec![
            Choice::new("Open in Browser", move |_, _, cx: &mut App| cx.open_url(&url)).primary(),
            Choice::cancel(),
        ],
    };
    view.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
}

/// Where the fields' order matters: the literals that list the values of the struct declared at `start` without field
/// names, also through the types made of it (`type Points []Point`). Another order would give their values to other
/// fields, without an error where the types allow it. An error when the search is incomplete.
async fn unkeyed_literals(
    host: &ide_host::Host,
    window: &str,
    path: PathBuf,
    start: Pos,
) -> IdeResult<Vec<(PathBuf, ide_core::Range)>> {
    let incomplete = || IdeError::invalid("the usages could not be searched");
    let mut breaking = Vec::new();
    let mut seen = HashSet::new();
    let mut queue = vec![(path, start, FieldOrder::Fields)];
    while let Some((path, at, order)) = queue.pop() {
        let doc = ide_host::ops::doc::doc_open(host, window, path).await?.id;
        let found = crate::hints::references(host, window, RequestId::next(), doc, at, false).await;
        ide_host::ops::doc::doc_close(host, window, doc).await?;
        let found = found?;
        if found.incomplete.is_some() {
            return Err(incomplete());
        }
        for usage in found.locations {
            let path = usage.path.to_path_buf();
            // As the server sees it: with the unsaved changes of an open file.
            let documents = &host.project(window)?.documents;
            let text = match documents.by_path(&path) {
                Some(doc) => documents.snapshot(doc)?.text.to_string(),
                None => crate::backend::read_text(host, &path)?,
            };
            let rope = gpui_kit::component::input::Rope::from(text.as_str());
            let offset = crate::lsp::offset_of(&rope, usage.range.start);
            match host.syntax().go_field_order_use(&text, offset, &order).ok_or_else(incomplete)? {
                FieldOrderUse::None => {}
                FieldOrderUse::Breaks => breaking.push((path, usage.range)),
                FieldOrderUse::Derived(name, order) => {
                    if seen.insert((path.clone(), name, order.clone())) {
                        queue.push((path, crate::lsp::pos_at(&rope, name), order));
                    }
                }
            }
        }
    }
    breaking.sort_by_key(|(path, range)| (path.clone(), range.start.line, range.start.col));
    breaking.dedup();
    Ok(breaking)
}

/// Reorders the fields once Find Usages shows that no literal depends on their order; otherwise says why not.
fn update_layout(view: &mut DocView, at: usize, window: &mut Window, cx: &mut Context<DocView>) {
    let text = view.text(cx);
    let Some(fix) = view.backend.host.syntax().go_struct_layout(&text, at).filter(|_| !view.read_only) else { return };
    let start = crate::lsp::pos_at(view.state.read(cx).text(), fix.at);
    let (path, origin) = (view.path.clone(), (view.path.clone(), start));
    let task = view.backend.call(cx, move |host, w| async move { unkeyed_literals(&host, &w, path, start).await });
    cx.spawn_in(window, async move |this, cx| {
        let found = task.await;
        this.update_in(cx, |view, window, cx| {
            let warn = |view: &DocView, source: &str, cx: &mut Context<DocView>| {
                view.say(Level::Warning, crate::locale::message(source, "name", &fix.name), cx)
            };
            match found {
                Err(_) => warn(view, "Cannot reorder the fields of '{name}': its usages could not be searched", cx),
                Ok(literals) if !literals.is_empty() => {
                    warn(view, "Cannot reorder the fields of '{name}': it is created without field names", cx);
                    let title = crate::locale::message("References to {name}", "name", &fix.name);
                    let access = vec![None; literals.len()];
                    let intel = view.intel.clone();
                    intel.update(cx, |i, cx| i.references_classified(title, literals, Some(origin), access, cx));
                }
                // The document may have changed during the search.
                Ok(_) if view.text(cx) != text || view.read_only => {}
                Ok(_) => view.state.update(cx, |s, cx| {
                    let caret = s.cursor();
                    s.edit_atomic(&fix.edits, &[(caret..caret, false)], window, cx);
                }),
            }
        })
        .ok();
    })
    .detach();
}

#[cfg(test)]
mod tests {
    #[test]
    fn titles_are_translated_with_the_code_they_quote() {
        crate::locale::set("ru");
        let flip = super::title("Flip '<' to '>'");
        let split = super::title("Split into 2 'if' statements");
        let style = super::title("Change field name style in tags to 'camelCase'");
        crate::locale::set("en");
        assert_eq!(style, "Изменить стиль имён полей в тегах на 'camelCase'");
        assert_eq!(flip, "Поменять местами операнды: '<' на '>'");
        assert_eq!(split, "Разделить на два оператора 'if'");
        assert_eq!(super::title("Flip '<' to '>'"), "Flip '<' to '>'");
    }
}
