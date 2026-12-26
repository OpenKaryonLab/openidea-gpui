//! RustRover's checkboxes beside the `[features]` of a Cargo.toml. They are those of the Cargo tool window: the same
//! project setting, which rust-analyzer and the runs of the package follow.

use crate::decor::{Mark, MarkKind};
use crate::editor::DocView;
use crate::prompt::Level;
use gpui_kit::component::input::{CodeActionProvider, EditorState, RopeExt};
use gpui_kit::*;
use ide_core::IdeEvent;
use ide_workspace::SettingsScope;
use regex::Regex;
use std::sync::LazyLock;

const KEY: &str = "languages.rust.features";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Feature {
    name: String,
    /// The row of its key.
    row: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Manifest {
    package: String,
    features: Vec<Feature>,
}

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    let strings = r#"(?s:""".*?"""|'''.*?''')|"(?:\\.|[^"\\\n])*"|'[^'\n]*'"#;
    Regex::new(&format!(r#"{strings}|#[^\n]*|[^\S\n]+|\n|[\[\]{{}}=,]|[^\s\[\]{{}}=,#"']+|["']"#))
        .expect("valid pattern")
});

fn unquote(token: &str) -> &str {
    ['"', '\''].iter().find_map(|q| token.strip_prefix(*q)?.strip_suffix(*q)).unwrap_or(token)
}

/// The package's name and `[features]`; none for a manifest without both. Reads the text as it is being typed.
fn parse(text: &str) -> Option<Manifest> {
    let (mut table, mut package, mut features) = (String::new(), None, Vec::new());
    let (mut line, mut depth, mut row): (Vec<(&str, u32)>, i32, u32) = (Vec::new(), 0, 0);
    let mut end_line = |line: &mut Vec<(&str, u32)>| {
        match line.as_slice() {
            [("[", _), rest @ ..] => {
                table = rest.iter().filter(|(t, _)| *t != "]").map(|(t, _)| unquote(t)).collect();
            }
            [(key, row), ("=", _), (value, _), ..] => {
                if table == "package" && unquote(key) == "name" {
                    package = Some(unquote(value).to_owned());
                }
                if table == "features" && *value == "[" {
                    features.push(Feature { name: unquote(key).to_owned(), row: *row });
                }
            }
            _ => {}
        }
        line.clear();
    };
    for token in TOKEN.find_iter(text).map(|m| m.as_str()) {
        if token == "\n" {
            row += 1;
            if depth <= 0 {
                end_line(&mut line);
            }
        } else if !token.starts_with('#') && !token.trim().is_empty() {
            depth += match token {
                "[" | "{" => 1,
                "]" | "}" => -1,
                _ => 0,
            };
            line.push((token, row));
            row += token.matches('\n').count() as u32;
        }
    }
    end_line(&mut line);
    package.filter(|_| !features.is_empty()).map(|package| Manifest { package, features })
}

/// Reads the manifest of the tab and puts a checkbox beside each of its features.
pub fn refresh(view: &mut DocView, cx: &mut Context<DocView>) {
    if !crate::manifest::is_manifest(&view.path) || view.read_only {
        return;
    }
    let settings = view.backend.effective();
    let mut marks = Vec::new();
    if settings.editor.show_gutter_icons
        && let Some(Manifest { package, features }) = parse(&view.text(cx))
    {
        let chosen = settings.languages.rust.features;
        marks.extend(features.into_iter().map(|f| {
            let name = format!("{package}/{}", f.name);
            Mark { row: f.row, kind: MarkKind::Feature { on: chosen.contains(&name), name } }
        }));
    }
    view.decor.marks.set_features(marks);
    view.state.update(cx, |_, cx| cx.notify());
}

/// The context action for `name` (`package/feature`).
pub fn title(name: &str, on: bool) -> String {
    let text = if on { "Disable feature '{0}'" } else { "Enable feature '{0}'" };
    crate::locale::message(text, "0", name.rsplit('/').next().unwrap_or(name))
}

/// Turns the feature `name` (`package/feature`) on or off and saves the choice for the project.
pub fn toggle(view: &mut DocView, name: String, cx: &mut Context<DocView>) {
    let mut chosen = view.backend.effective().languages.rust.features;
    if chosen.contains(&name) {
        chosen.retain(|n| *n != name);
    } else {
        chosen.push(name);
    }
    let value = serde_json::to_string(&chosen).unwrap_or_else(|_| "[]".into());
    let task = view.backend.call(cx, move |host, w| async move {
        ide_host::ops::project::settings_set(&host, &w, SettingsScope::Project, KEY.into(), value).map(drop)
    });
    cx.spawn(async move |view, cx| {
        let result = task.await;
        view.update(cx, |view, cx| match result {
            Ok(()) => view.backend.emit(IdeEvent::SettingsChanged { key: KEY.into() }),
            Err(e) => view.say(Level::Error, e.message, cx),
        })
        .ok();
    })
    .detach();
}

/// The checkbox of the caret's line in Show Context Actions (Alt+Enter).
pub struct Toggle {
    pub view: WeakEntity<DocView>,
}

impl CodeActionProvider for Toggle {
    fn id(&self) -> SharedString {
        "cargo-features".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let row = state.read(cx).text().offset_to_point(range.start).row as u32;
        let view = self.view.clone();
        // Show Quick Fixes asks from inside the view's own update.
        cx.spawn(async move |cx| {
            let found = cx.update(|cx| view.upgrade().and_then(|v| v.read(cx).decor.marks.feature_at(row)));
            let action = found.map(|(name, on)| lsp_types::CodeAction {
                title: title(&name, on),
                kind: Some(lsp_types::CodeActionKind::REFACTOR_REWRITE),
                data: Some(name.into()),
                ..Default::default()
            });
            Ok(action.into_iter().collect())
        })
    }

    fn perform_code_action(
        &self,
        _: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        if let Some(name) = action.data.as_ref().and_then(|d| d.as_str()).map(str::to_owned) {
            let view = self.view.clone();
            window.defer(cx, move |_, cx| {
                view.update(cx, |view, cx| toggle(view, name, cx)).ok();
            });
        }
        Task::ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn features_are_read_with_their_rows() {
        let text = "[package]\nname = \"app\" # x\n\n[features]\ndefault = [\"std\"]\nstd = []\n\"net\" = [\n  \"tls\", # why\n  'dep:x',\n]\ntls = []\n[dependencies]\nserde = \"1\"\n";
        let found = parse(text).unwrap();
        assert_eq!(found.package, "app");
        let read: Vec<_> = found.features.iter().map(|f| (f.name.as_str(), f.row)).collect();
        assert_eq!(read, [("default", 4), ("std", 5), ("net", 6), ("tls", 10)]);
        assert_eq!(parse("[features]\na = []\n"), None, "a workspace has no package");
        assert_eq!(parse("[package]\nname = 'a'\n"), None);
        assert_eq!(parse("[package]\nname = 'a'\n[package.metadata.x.features]\na = []\n"), None);
    }
}
