//! Java to Kotlin (the converter in `ide-language`): Code › Convert Java File to Kotlin File, and the offer to convert
//! Java code pasted into a Kotlin file. What cannot be converted stays as commented Java under a `TODO` line.

use crate::actions::{Out, Sel, apply};
use crate::editor::{DocEvent, DocView};
use crate::prompt::{Choice, Level, Prompt};
use gpui_kit::*;
use ide_language::JavaToKotlin;
use std::ops::Range;
use std::path::PathBuf;

/// Longer pastes are not looked at.
const MAX_PASTE: usize = 200_000;

fn not_converted(problems: &[String]) -> String {
    format!(
        "Some Java code could not be converted and is left commented out under a TODO line:\n{}",
        problems.join("\n")
    )
}

impl DocView {
    /// Rewrites this Java file as Kotlin, renames it to `.kt` and opens it in place of this tab.
    pub(crate) fn convert_to_kotlin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.language != "java" || self.read_only || self.converting_to_kotlin {
            return;
        }
        self.converting_to_kotlin = true;
        let path = self.path.clone();
        // The tab may be gone by then: it follows the file that the edit renames.
        let overlay = self.overlay.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let out = ide_host::ops::syntax::syntax_java_file_to_kotlin(&host, &w, path).await?;
            ide_host::ops::lsp::apply_workspace_edit(&host, &w, out.edit).await?;
            Ok((PathBuf::from(out.target), out.problems))
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = task.await;
            let said = match &done {
                Ok((_, problems)) if problems.is_empty() => None,
                Ok((_, problems)) => Some((Level::Warning, not_converted(problems))),
                Err(e) => Some((Level::Error, format!("Cannot convert to Kotlin: {}", e.message))),
            };
            if let Some((level, text)) = said {
                overlay.update(cx, |o, cx| o.notify(level, text, cx));
            }
            this.update_in(cx, |this, _, cx| {
                this.converting_to_kotlin = false;
                if let Ok((target, _)) = done {
                    cx.emit(DocEvent::Converted(target));
                }
            })
            .ok();
        })
        .detach();
    }
}

/// After a paste into a Kotlin file: when the text is Java, offers to convert it.
pub fn pasted(view: &mut DocView, ranges: &[(Range<usize>, String)], window: &mut Window, cx: &mut Context<DocView>) {
    let [(range, text)] = ranges else { return };
    if view.language != "kotlin" || view.read_only || text.len() > MAX_PASTE {
        return;
    }
    if !text.contains(';') && !text.contains("class ") {
        return;
    }
    let (range, text) = (range.clone(), text.clone());
    let java = text.clone();
    let task = view.backend.call(cx, move |host, _| async move {
        ide_host::ops::syntax::syntax_java_fragment_to_kotlin(&host, java).await
    });
    cx.spawn_in(window, async move |this, cx| {
        let Ok(Some(out)) = task.await else { return };
        this.update_in(cx, |this, window, cx| offer(this, range, text, out, window, cx)).ok();
    })
    .detach();
}

fn still_there(view: &DocView, range: &Range<usize>, text: &str, cx: &App) -> bool {
    !view.read_only && view.state.read(cx).text().to_string().get(range.clone()) == Some(text)
}

fn offer(
    view: &mut DocView,
    range: Range<usize>,
    text: String,
    out: JavaToKotlin,
    window: &mut Window,
    cx: &mut Context<DocView>,
) {
    if !still_there(view, &range, &text, cx) {
        return;
    }
    let entity = cx.entity();
    let prompt = Prompt {
        title: "Convert Code from Java".into(),
        body: "The pasted code looks like Java. Convert it to Kotlin?".into(),
        input: None,
        choices: vec![
            Choice::new("Convert", move |_, window, cx| {
                entity.update(cx, |view, cx| convert_pasted(view, range, text, out, window, cx))
            })
            .primary(),
            Choice::cancel(),
        ],
    };
    view.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
}

fn convert_pasted(
    view: &mut DocView,
    range: Range<usize>,
    text: String,
    out: JavaToKotlin,
    window: &mut Window,
    cx: &mut Context<DocView>,
) {
    if !still_there(view, &range, &text, cx) {
        return;
    }
    let doc = view.state.read(cx).text().to_string();
    let kotlin = indented(&doc, range.start, &out.text, text.ends_with('\n'));
    let end = range.start + kotlin.len();
    view.state
        .update(cx, |s, cx| apply(s, Out { edits: vec![(range, kotlin)], sels: vec![Sel::caret(end)] }, window, cx));
    if !out.problems.is_empty() {
        view.say(Level::Warning, not_converted(&out.problems), cx);
    }
}

/// `kotlin` put where a paste started at byte `at` of `doc`: the lines after the first take the indentation of
/// that line, and it ends with a line break only when the paste did.
pub fn indented(doc: &str, at: usize, kotlin: &str, newline: bool) -> String {
    let line = &doc[doc[..at].rfind('\n').map_or(0, |i| i + 1)..at];
    let indent = &line[..line.len() - line.trim_start().len()];
    let mut out = String::new();
    for (i, l) in kotlin.trim_end_matches('\n').split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
            if !l.is_empty() {
                out.push_str(indent);
            }
        }
        out.push_str(l);
    }
    if newline {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn converted_code_takes_the_indentation_of_the_paste() {
        let doc = "fun main() {\n    \n}\n";
        let at = doc.find("    \n").unwrap() + 4;
        assert_eq!(
            indented(doc, at, "val a: Int = 1\nif (a > 0) {\n    println(a)\n}\n", false),
            "val a: Int = 1\n    if (a > 0) {\n        println(a)\n    }"
        );
        assert_eq!(indented("", 0, "val a: Int = 1\n", true), "val a: Int = 1\n");
    }
}
