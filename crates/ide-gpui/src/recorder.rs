//! Non-Vim editing macros. Input is observed only in a focused document, never in a generic input or password field.
mod library;
use crate::editor::DocView;
use crate::prompt::{Choice, Level, Prompt};
use crate::workspace::Workspace;
use gpui_kit::base::input;
use gpui_kit::component::input::InputEditsEvent;
use gpui_kit::*;
use library::{Library, Step};
use std::path::PathBuf;

actions!(macros, [StartRecordingMacro, StopRecordingMacro, PlayLastMacro, NameLastMacro]);

#[derive(Clone, Debug, PartialEq, Action, serde::Serialize, serde::Deserialize)]
#[action(namespace = macros, no_json)]
pub struct NamedMacro {
    pub id: u64,
    pub delete: bool,
}

#[derive(Default)]
struct Recorder {
    recording: Option<(AnyWindowHandle, Vec<Step>)>,
    last: Vec<Step>,
    playing: bool,
    saved: Library,
    load_error: Option<String>,
    file: PathBuf,
}
impl Global for Recorder {}

pub(crate) fn init(file: PathBuf, cx: &mut App) {
    let mut recorder = Recorder { file, ..Default::default() };
    match Library::load(&recorder.file) {
        Ok(saved) => recorder.saved = saved,
        Err(e) => recorder.load_error = Some(format!("Cannot read saved macros: {e}")),
    }
    cx.set_global(recorder);
}

pub fn names(cx: &App) -> Vec<(u64, String)> {
    cx.try_global::<Recorder>()
        .map(|r| r.saved.names().map(|(id, name)| (id, name.into())).collect())
        .unwrap_or_default()
}

fn edit_library(cx: &mut App, edit: impl FnOnce(&mut Library) -> Result<(), String>) -> Result<(), String> {
    let recorder = cx.global_mut::<Recorder>();
    if let Some(e) = &recorder.load_error {
        return Err(e.clone());
    }
    let mut library = recorder.saved.clone();
    edit(&mut library)?;
    library.save(&recorder.file)?;
    recorder.saved = library;
    crate::settings::keymap::sync(cx);
    Ok(())
}

fn capturing(view: &DocView, window: &Window, cx: &App) -> bool {
    cx.try_global::<Recorder>()
        .is_some_and(|r| !r.playing && r.recording.as_ref().is_some_and(|(w, _)| *w == window.window_handle()))
        && !view.read_only
        && !crate::vim::enabled(cx)
        && view.focused(window, cx)
}

pub(crate) fn edits(view: &DocView, event: &InputEditsEvent, window: &Window, cx: &mut App) {
    if !capturing(view, window, cx) {
        return;
    }
    let Some((_, steps)) = &mut cx.global_mut::<Recorder>().recording else { return };
    for (edit, after) in event.edits() {
        if edit.new_end_byte <= edit.start_byte {
            continue;
        }
        let value = after.slice(edit.start_byte..edit.new_end_byte).to_string();
        match steps.last_mut() {
            Some(Step::Text(text)) => text.push_str(&value),
            _ => steps.push(Step::Text(value)),
        }
    }
}

// This is also the playback allowlist. A macro file can never dispatch arbitrary IDE commands.
macro_rules! supported {
    ($m:ident) => {
        $m!(
            MoveDown,
            MoveUp,
            MoveLeft,
            MoveRight,
            MoveToStartOfLine,
            MoveToEndOfLine,
            MoveToStart,
            MoveToEnd,
            MoveToNextWord,
            MoveToPreviousWord,
            SelectToEndOfLine,
            SelectToStartOfLine,
            Backspace,
            Delete
        )
    };
}

pub(crate) fn observe(mut root: Div, cx: &Context<DocView>) -> Div {
    macro_rules! capture {
        ($($action:ident),*) => {
            $(root = root.capture_action(cx.listener(|view,action:&input::$action,window,cx| {
                if capturing(view,window,cx)
                    && let Some((_,steps)) = &mut cx.global_mut::<Recorder>().recording
                {
                    steps.push(Step::Action(action.name().into()));
                }
            }));)*
        }
    }
    supported!(capture);
    root
}

fn action(name: &str) -> Option<Box<dyn Action>> {
    macro_rules! lookup {
        ($($action:ident),*) => {
            $(if name == input::$action::name_for_type() {
                return Some(Box::new(input::$action));
            })*
        };
    }
    supported!(lookup);
    None
}

pub(crate) fn release(window: AnyWindowHandle, cx: &mut App) {
    if let Some(recorder) = cx.try_global::<Recorder>()
        && recorder.recording.as_ref().is_some_and(|(w, _)| *w == window)
    {
        cx.global_mut::<Recorder>().recording = None;
    }
}

impl Workspace {
    pub(crate) fn start_macro(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::vim::enabled(cx) {
            return self.notify(Level::Info, "Turn off Vim before recording an editor macro", cx);
        }
        let Some(doc) = self.active_editor(cx) else { return };
        if cx.global::<Recorder>().recording.is_some() {
            return self.notify(Level::Info, "A macro is already being recorded", cx);
        }
        let focus = doc.read(cx).state.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.global_mut::<Recorder>().recording = Some((window.window_handle(), Vec::new()));
        self.notify(Level::Info, "Recording editor macro. Use Stop Recording Macro to finish.", cx);
    }

    pub(crate) fn stop_macro(&mut self, cx: &mut Context<Self>) {
        let recorder = cx.global_mut::<Recorder>();
        let Some((_, steps)) = recorder.recording.take() else {
            return self.notify(Level::Info, "No macro is being recorded", cx);
        };
        if steps.is_empty() {
            return self.notify(Level::Info, "No editor steps were recorded", cx);
        }
        recorder.last = steps;
        self.notify(Level::Info, "Macro recorded. Use Play Last Macro or Name Last Macro.", cx);
    }

    pub(crate) fn name_macro(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let last = cx.global::<Recorder>().last.clone();
        if last.is_empty() {
            return self.notify(Level::Info, "Record a macro first", cx);
        }
        let ws = cx.weak_entity();
        let prompt = Prompt {
            title: "Name Last Macro".into(),
            body: "Macro name".into(),
            input: Some(String::new()),
            choices: vec![
                Choice::new("Save", move |typed, _, cx| {
                    let name = typed.unwrap_or_default();
                    let result = edit_library(cx, |saved| saved.insert(&name, last).map(drop));
                    ws.update(cx, |w, cx| match result {
                        Ok(()) => w.notify(Level::Info, "Macro saved. Assign a shortcut in Settings › Keymap.", cx),
                        Err(e) => w.notify(Level::Error, e, cx),
                    })
                    .ok();
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay().update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub(crate) fn named_macro(&mut self, a: &NamedMacro, window: &mut Window, cx: &mut Context<Self>) {
        if !a.delete {
            return self.play_macro(Some(a.id), window, cx);
        }
        let ws = cx.weak_entity();
        let id = a.id;
        let Some((_, name)) = names(cx).into_iter().find(|(n, _)| *n == id) else { return };
        let prompt = Prompt {
            title: "Delete Macro".into(),
            body: format!("Delete “{name}” and its shortcut?"),
            input: None,
            choices: vec![
                Choice::new("Delete", move |_, _, cx| {
                    let result = edit_library(cx, |saved| {
                        saved.remove(id);
                        Ok(())
                    });
                    ws.update(cx, |w, cx| match result {
                        Ok(()) => w.notify(Level::Info, "Macro deleted", cx),
                        Err(e) => w.notify(Level::Error, e, cx),
                    })
                    .ok();
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.overlay().update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub(crate) fn play_macro(&mut self, id: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.active_editor(cx) else { return };
        if doc.read(cx).read_only || crate::vim::enabled(cx) {
            return self.notify(Level::Info, "Macro playback needs a writable editor with Vim off", cx);
        }
        let recorder = cx.global::<Recorder>();
        if recorder.playing {
            return self.notify(Level::Error, "Recursive macro playback stopped", cx);
        }
        let steps = id.map_or_else(|| recorder.last.clone(), |id| vec![Step::Call(id)]);
        let plan = match recorder.saved.expand(&steps) {
            Ok(plan) if plan.is_empty() => return self.notify(Level::Info, "Record a macro first", cx),
            Ok(plan) => plan,
            Err(e) => return self.notify(Level::Error, e, cx),
        };
        if plan.iter().any(|s| matches!(s,Step::Action(name) if action(name).is_none())) {
            return self.notify(Level::Error, "Macro uses an unsupported editor action", cx);
        }
        if let Some((owner, recorded)) = &mut cx.global_mut::<Recorder>().recording
            && *owner == window.window_handle()
        {
            recorded.extend(steps);
        }
        let state = doc.read(cx).state.clone();
        let focus = state.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        // Leave the Workspace action handler before dispatching to the focused document.
        window.defer(cx, move |window, cx| {
            cx.global_mut::<Recorder>().playing = true;
            for step in plan {
                if !focus.is_focused(window) || doc.read(cx).read_only {
                    break;
                }
                match step {
                    Step::Text(text) => state.update(cx, |s, cx| s.replace(text, window, cx)),
                    Step::Action(name) => {
                        if let Some(a) = action(&name) {
                            focus.dispatch_action(a.as_ref(), window, cx);
                        }
                    }
                    Step::Call(_) => unreachable!("expanded before playback"),
                }
            }
            // InputEditsEvent is delivered after the entity update, before this deferred callback.
            cx.defer(|cx| cx.global_mut::<Recorder>().playing = false);
        });
    }
}
