//! Dependencies a `pom.xml` declares twice in one `<dependencies>` block: a warning on each of them, and Remove
//! duplicate dependency in Show Context Actions. The host resolves the coordinates with the POM's parents and profiles.

use crate::backend::BackendEvent;
use crate::editor::DocView;
use crate::lsp::Slot;
use crate::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_build::maven::PomDuplicateDependency;
use ide_core::{Diagnostic, IdeEvent, Pos, Severity};
use std::ops::Range;
use std::path::Path;
use std::time::Duration;

/// The producer of the problems, as the inspection profile names it.
pub const PRODUCER: &str = "maven-duplicate-dependencies";
const INSPECTION: &str = "builtin:maven-duplicate-dependencies";
const DELAY: Duration = Duration::from_millis(300);

#[derive(Default)]
pub struct Check {
    slot: Slot,
    task: Option<Task<()>>,
    /// What the last check found, for the text with this stamp.
    found: (u64, Vec<PomDuplicateDependency>),
}

/// A POM by its name. A module may name any other file; the check of those begins with `is_pom_text`.
fn is_pom(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    name == "pom.xml" || name.ends_with(".pom") || (name.starts_with("pom-") && name.ends_with(".xml"))
}

pub fn is_xml(path: &Path) -> bool {
    is_pom(path) || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("xml"))
}

fn is_pom_text(text: &str) -> bool {
    text.contains("://maven.apache.org/POM/")
}

pub fn message(found: &PomDuplicateDependency) -> String {
    let lines = found.other_lines.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
    let coordinate = &found.coordinate;
    match (found.extra_other_lines, found.other_lines.len()) {
        (0, 1) => format!("Duplicate dependency '{coordinate}' (also declared on line {lines})"),
        (0, _) => format!("Duplicate dependency '{coordinate}' (also declared on lines {lines})"),
        (more, _) => format!("Duplicate dependency '{coordinate}' (also declared on lines {lines}, and {more} more)"),
    }
}

/// Checks the POM again once its text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if !is_xml(&view.path) || view.read_only {
        return;
    }
    let Some(provider) = view.provider() else { return };
    let slot = view.pomdup.slot.clone();
    view.pomdup.task = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let asked = this.update(cx, |v, cx| {
            let text = v.text(cx);
            if !is_pom(&v.path) && !is_pom_text(&text) {
                return None;
            }
            let pom = v.path.to_string_lossy().into_owned();
            let task = provider.ask(&slot, text.len(), cx, |host, w, id, _| async move {
                ide_host::ops::build::maven_duplicate_dependencies(&host, &w, pom, id).await
            });
            Some((stamp(&text), task))
        });
        let Ok(Some((of, task))) = asked else { return };
        let Ok(found) = task.await else { return };
        this.update(cx, |v, cx| {
            if stamp(&v.text(cx)) != of || (found.is_empty() && v.pomdup.found.1.is_empty()) {
                return;
            }
            let problems = found
                .iter()
                .map(|f| Diagnostic {
                    range: f.open_tag,
                    severity: Severity::Warning,
                    message: message(f),
                    source: Some("Maven".into()),
                    code: None,
                    unnecessary: false,
                    deprecated: false,
                    server: None,
                })
                .collect();
            v.pomdup.found = (of, found);
            let path = v.path.clone();
            v.intel.clone().update(cx, |i, cx| i.publish(path, PRODUCER, problems, cx));
        })
        .ok();
    }));
}

/// Another POM changed, as a parent's properties may decide the coordinates; or the project became trusted, or the Maven
/// settings changed.
pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    if !is_xml(&view.path) {
        return;
    }
    let pom = |doc: &ide_core::DocId| {
        let project = view.backend.host.project(&view.backend.window).ok();
        project.and_then(|p| p.documents.identity(*doc).ok()).is_some_and(|(path, _)| is_pom(&path))
    };
    let stale = match event {
        BackendEvent::Edited { doc, .. } | BackendEvent::Saved { doc, .. } => pom(doc),
        BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) => {
            [created, modified, removed].into_iter().flatten().any(|p| is_pom(p))
        }
        BackendEvent::Ide(IdeEvent::ProjectTrustChanged { trusted: true, .. }) => true,
        BackendEvent::Ide(IdeEvent::SettingsChanged { key }) => {
            key.is_empty() || key == "settings.toml" || key.starts_with("languages.java")
        }
        _ => false,
    };
    if stale {
        schedule(view, false, cx);
    }
}

fn offset(text: &str, pos: Pos) -> usize {
    let start = text.split_inclusive('\n').take(pos.line as usize).map(str::len).sum::<usize>();
    let mut units = 0;
    let line = &text[start..];
    let col = line.char_indices().find(|(_, c)| {
        let here = units;
        units += c.len_utf16() as u32;
        here >= pos.col || *c == '\n'
    });
    start + col.map_or(line.len(), |(i, _)| i)
}

/// The bytes that go with the element at `from..to`: its whole lines when nothing else is on them.
fn removal(text: &str, from: usize, to: usize) -> Range<usize> {
    let start = text[..from].rfind('\n').map_or(0, |i| i + 1);
    let end = text[to..].find('\n').map(|i| to + i);
    let blank = |s: &str| s.chars().all(|c| matches!(c, ' ' | '\t' | '\r'));
    if !blank(&text[start..from]) || !blank(&text[to..end.unwrap_or(text.len())]) {
        return from..to;
    }
    match end {
        Some(end) => start..end + 1,
        None => start.saturating_sub(1)..text.len(),
    }
}

pub struct Fix {
    pub view: WeakEntity<DocView>,
}

impl Fix {
    pub fn install(view: WeakEntity<DocView>, path: &Path, state: &mut EditorState) {
        if is_xml(path) {
            state.lsp_mut().code_action_providers.push(std::rc::Rc::new(Fix { view }));
        }
    }
}

impl CodeActionProvider for Fix {
    fn id(&self) -> SharedString {
        PRODUCER.into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let text = state.read(cx).text().to_string();
        let view = self.view.clone();
        cx.spawn(async move |cx| {
            // Show Quick Fixes asks from inside the view's own update: it is read once that is over.
            let found = cx.update(|cx| {
                let v = view.upgrade()?.read(cx);
                let profile = crate::inspections::profile_of(&v.backend.effective());
                let off = profile.get(INSPECTION).is_some_and(|o| o.enabled == Some(false));
                (!off && !v.read_only && v.pomdup.found.0 == stamp(&text)).then(|| v.pomdup.found.1.clone())
            });
            let actions = found.into_iter().flatten().filter_map(|f| {
                let (from, to) = (offset(&text, f.element.start), offset(&text, f.element.end));
                if range.end < from || range.start > to {
                    return None;
                }
                let gone = removal(&text, from, to);
                let edits = vec![(gone.start, gone.end, String::new())];
                let carried = Carried { stamp: stamp(&text), edits, select: (gone.start, gone.start), also: None };
                Some(lsp_types::CodeAction {
                    title: crate::locale::text("Remove duplicate dependency").to_string(),
                    kind: Some(lsp_types::CodeActionKind::QUICKFIX),
                    is_preferred: Some(true),
                    data: serde_json::to_value(carried).ok(),
                    ..Default::default()
                })
            });
            Ok(actions.collect())
        })
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        crate::pyintent::perform(state, action, window, cx);
        Task::ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_removed_dependency_takes_its_own_lines_along() {
        let without = |text: &str| {
            let (from, to) = (text.rfind("<dependency>").unwrap(), text.rfind("</dependency>").unwrap() + 13);
            let gone = removal(text, from, to);
            format!("{}{}", &text[..gone.start], &text[gone.end..])
        };
        let lines = "<dependencies>\n  <dependency>\n    <groupId>g</groupId>\n  </dependency>\n</dependencies>";
        assert_eq!(without(lines), "<dependencies>\n</dependencies>");
        assert_eq!(without(&lines.replace('\n', "\r\n")), "<dependencies>\r\n</dependencies>");
        let inline = "<dependencies><dependency>a</dependency><dependency>b</dependency></dependencies>";
        assert_eq!(without(inline), "<dependencies><dependency>a</dependency></dependencies>");
        assert_eq!(without("<project>\n  <dependency>x</dependency>"), "<project>");
    }

    #[test]
    fn the_message_names_the_other_lines() {
        let of = |other_lines: &[u32], extra_other_lines| {
            message(&PomDuplicateDependency {
                open_tag: ide_core::Range::new(Pos::new(0, 0), Pos::new(0, 1)),
                element: ide_core::Range::new(Pos::new(0, 0), Pos::new(0, 1)),
                coordinate: "g:a".into(),
                other_lines: other_lines.to_vec(),
                extra_other_lines,
            })
        };
        assert_eq!(of(&[8], 0), "Duplicate dependency 'g:a' (also declared on line 8)");
        assert_eq!(of(&[4, 5], 0), "Duplicate dependency 'g:a' (also declared on lines 4, 5)");
        assert_eq!(of(&[4, 5], 9), "Duplicate dependency 'g:a' (also declared on lines 4, 5, and 9 more)");
    }
}
