//! Pydantic `field_validator` names in the editor: completion of the model's fields, Go to Declaration
//! on a name, and one warning for a name no field declares. The model's base lives in another module.
//!
//! The feature needs no language server: the test's Python has none.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use ide_gpui::editor::DocView;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const BASE: &str = "\
from pydantic import BaseModel


class Base(BaseModel):
    id: int
";

const USER: &str = "\
from pydantic import field_validator, field_validator as fv

from models import Base


class User(Base):
    name: str

    @field_validator(\"name\", \"emial\")
    def clean(cls, v):
        return v

    @field_validator(\"id\")
    def ident(cls, v):
        return v

    @fv(\"name\")
    def aliased(cls, v):
        return v
";

fn until(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !done(&mut rig.cx) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn open_focused(rig: &mut Rig, file: &Path) -> Entity<DocView> {
    let f = file.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(f.clone(), None, window, cx)));
    let (ws, want) = (rig.ws.clone(), file.to_path_buf());
    until(rig, "the file", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == want))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    view
}

/// Puts the caret `into` bytes after the first `text` in `view`.
fn caret_in(rig: &mut Rig, view: &Entity<DocView>, text: &str, into: usize) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at =
        state.read_with(&rig.cx, |s, _| s.text().to_string().find(text).unwrap_or_else(|| panic!("{text}")) + into);
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.dismiss_lsp_overlays(cx);
        s.set_selected_range(at..at, cx);
        s.focus(window, cx);
    });
}

/// The 1-based line of the caret once the active editor shows `file`.
fn caret_line_in(rig: &mut Rig, file: &Path) -> u32 {
    let (ws, want) = (rig.ws.clone(), file.to_path_buf());
    until(rig, "the file", move |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).active().is_some_and(|v| v.read(cx).path == want))
    });
    rig.ws.read_with(&rig.cx, |w, cx| {
        let v = w.editors().read(cx).active().unwrap().read(cx);
        let s = v.state.read(cx);
        ide_gpui::lsp::pos_at(s.text(), s.cursor()).line + 1
    })
}

/// Go to Declaration with the caret `into` bytes after `text`, until the editor shows `file` at the 1-based `line`.
fn declaration(rig: &mut Rig, view: &Entity<DocView>, text: &str, into: usize, file: &Path, line: u32) {
    caret_in(rig, view, text, into);
    let (ws, want) = (rig.ws.clone(), file.to_path_buf());
    let from = view.read_with(&rig.cx, |v, _| v.path.clone());
    let mut asked = Instant::now() - Duration::from_secs(60);
    until(rig, "the declaration", move |cx| {
        if asked.elapsed() > Duration::from_secs(3) {
            cx.dispatch_action(gpui_kit::component::input::GoToDefinition);
            asked = Instant::now();
        }
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let v = v.read(cx);
                let s = v.state.read(cx);
                v.path == want && (want != from || ide_gpui::lsp::pos_at(s.text(), s.cursor()).line + 1 == line)
            })
        })
    });
    assert_eq!(caret_line_in(rig, file), line, "{text}");
}

/// Replaces the first `from` in `view`'s text.
fn replace(rig: &mut Rig, view: &Entity<DocView>, from: &str, to: &str) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = state.read_with(&rig.cx, |s, _| s.text().to_string().find(from).unwrap());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(at..at + from.len(), cx);
        s.replace(to, window, cx);
    });
}

/// Waits until `file` has a pydantic warning with `message` (`None`: none at all).
fn warned(rig: &mut Rig, file: &Path, message: Option<&str>) {
    let (ws, file, message) = (rig.ws.clone(), file.to_path_buf(), message.map(str::to_owned));
    until(rig, "the warnings", move |cx| {
        ws.read_with(cx, |w, cx| {
            let found = w.intel().read(cx).diagnostics_for(&file);
            let mut ours = found.iter().filter(|d| d.source.as_deref() == Some("pydantic"));
            match &message {
                Some(m) => ours.any(|d| d.message == *m),
                None => ours.next().is_none(),
            }
        })
    });
}

fn warnings(rig: &mut Rig, file: &Path) -> Vec<(u32, String)> {
    rig.ws.read_with(&rig.cx, |w, cx| {
        w.intel()
            .read(cx)
            .diagnostics_for(file)
            .iter()
            .filter(|d| d.source.as_deref() == Some("pydantic"))
            .map(|d| (d.range.start.line + 1, d.message.clone()))
            .collect()
    })
}

#[gpui_kit::test]
fn a_validator_name_completes_leads_to_its_field_and_a_misspelled_one_is_flagged_once(cx: &mut TestAppContext) {
    let mut rig = rig_prepared(cx, &[], false, |project| {
        let languages = project.parent().unwrap().join("config/languages");
        std::fs::create_dir_all(&languages).unwrap();
        let python = "id = \"python\"\nname = \"Python\"\nextensions = [\"py\"]\nline-comment = \"#\"\n";
        let python = format!("{python}ui-mode = \"Python\"\ntree-sitter = \"python\"\n");
        std::fs::write(languages.join("python.toml"), python).unwrap();
        std::fs::write(project.join("models.py"), BASE).unwrap();
        std::fs::write(project.join("user.py"), USER).unwrap();
    });
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let root = dunce::canonicalize(rig.project()).unwrap();
    let (user, models): (PathBuf, PathBuf) = (root.join("user.py"), root.join("models.py"));
    let view = open_focused(&mut rig, &user);

    // One warning on the misspelled name, while `name` and the inherited `id` are fine.
    let (ws, file) = (rig.ws.clone(), user.clone());
    until(&mut rig, "the warning", move |cx| {
        ws.read_with(cx, |w, cx| {
            w.intel().read(cx).diagnostics_for(&file).iter().any(|d| d.source.as_deref() == Some("pydantic"))
        })
    });
    let found = warnings(&mut rig, &user);
    assert_eq!(found, [(9, "Field 'emial' is not declared in 'User'".to_owned())]);

    // Go to Declaration: the own field, then the one inherited from the other module.
    declaration(&mut rig, &view, "\"name\"", 2, &user, 7);
    let view = open_focused(&mut rig, &user);
    declaration(&mut rig, &view, "field_validator(\"id\"", 18, &models, 5);
    let view = open_focused(&mut rig, &user);
    declaration(&mut rig, &view, "fv(\"name\"", 5, &user, 7);

    // Editing the base model in its own tab changes the warnings of the file that uses it.
    let base_view = open_focused(&mut rig, &models);
    replace(&mut rig, &base_view, "id: int", "ident: int");
    warned(&mut rig, &user, Some("Field 'id' is not declared in 'User'"));
    replace(&mut rig, &base_view, "ident: int", "id: int");
    let (ws, file) = (rig.ws.clone(), user.clone());
    until(&mut rig, "only the misspelling", move |cx| {
        ws.read_with(cx, |w, cx| {
            let found = w.intel().read(cx).diagnostics_for(&file);
            found.iter().filter(|d| d.source.as_deref() == Some("pydantic")).count() == 1
        })
    });

    // Completion in a new validator's string lists the own fields and the inherited ones.
    let view = open_focused(&mut rig, &user);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let end = state.read_with(&rig.cx, |s, _| s.text().len());
    let added = "\n    @field_validator(\"\")\n    def more(cls, v):\n        return v\n";
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(end..end, cx);
        s.insert(added, window, cx);
        let inside = end + added.find("(\"").unwrap() + 2;
        s.set_selected_range(inside..inside, cx);
    });
    rig.cx.run_until_parked();
    let s = state.clone();
    let mut asked = Instant::now() - Duration::from_secs(60);
    until(&mut rig, "the fields in the completion", move |cx| {
        if asked.elapsed() > Duration::from_secs(3) {
            s.update_in(cx, |s, window, cx| {
                s.dismiss_lsp_overlays(cx);
                s.show_completions(window, cx)
            });
            asked = Instant::now();
        }
        s.read_with(cx, |s, _| {
            let items = &s.completion_menu_state().items;
            items.iter().any(|i| i.label == "name") && items.iter().any(|i| i.label == "id")
        })
    });
    let labels: Vec<String> =
        state.read_with(&rig.cx, |s, _| s.completion_menu_state().items.iter().map(|i| i.label.clone()).collect());
    let at = |name: &str| labels.iter().position(|l| l == name).unwrap_or_else(|| panic!("{name} in {labels:?}"));
    assert!(at("name") < at("id"), "the model's own fields come first: {labels:?}");
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(end..end + added.len(), cx);
        s.replace("", window, cx);
    });
    assert_eq!(state.read_with(&rig.cx, |s, _| s.text().to_string()), USER);

    // A second view of the file: closing it leaves the warning, the first view still shows the file.
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| w.editors().update(cx, |a, cx| a.split(ide_gpui::groups::Dir::Row, false, cx)))
    });
    let ws = rig.ws.clone();
    until(&mut rig, "the second view", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).shown().len() == 2));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.editors().update(cx, |a, cx| a.close_active(window, cx))));
    let ws = rig.ws.clone();
    until(&mut rig, "the view closed", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).shown().len() == 1));
    rig.cx.executor().advance_clock(Duration::from_secs(1));
    rig.cx.run_until_parked();
    assert_eq!(warnings(&mut rig, &user).len(), 1, "the other view keeps the warning");

    // Fixing the name clears it; a new misspelling is flagged again, and the inspection can be turned off.
    replace(&mut rig, &view, "emial", "name");
    let (ws, file) = (rig.ws.clone(), user.clone());
    until(&mut rig, "the warning goes", move |cx| {
        ws.read_with(cx, |w, cx| {
            !w.intel().read(cx).diagnostics_for(&file).iter().any(|d| d.source.as_deref() == Some("pydantic"))
        })
    });
    replace(&mut rig, &view, "\"name\", \"name\"", "\"name\", \"ghost\"");
    let (ws, file) = (rig.ws.clone(), user.clone());
    until(&mut rig, "the warning is back", move |cx| {
        ws.read_with(cx, |w, cx| {
            w.intel().read(cx).diagnostics_for(&file).iter().any(|d| d.source.as_deref() == Some("pydantic"))
        })
    });
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|_, cx| {
        backend
            .call(cx, |host, w| async move {
                let off = r#"{"builtin:pydantic-fields":{"enabled":false}}"#;
                let global = ide_workspace::SettingsScope::Global;
                ide_host::ops::project::settings_set(&host, &w, global, "inspections.default".into(), off.into())
                    .map(drop)
            })
            .detach()
    });
    let (ws, file) = (rig.ws.clone(), user.clone());
    until(&mut rig, "the inspection is off", move |cx| {
        ws.read_with(cx, |w, cx| {
            !w.intel().read(cx).diagnostics_for(&file).iter().any(|d| d.source.as_deref() == Some("pydantic"))
        })
    });
}
