//! Non-Vim editing macros. Input is observed only in a focused document, never in a generic input or password field.
mod library;
use crate::editor::DocView;
use crate::prompt::{Choice, Level, Prompt};
use crate::workspace::Workspace;
use gpui_kit::base::input;
use gpui_kit::component::input::InputEditsEvent;
use gpui_kit::component::input::{Rope, RopeExt as _};
use gpui_kit::*;
use library::{Library, Step};
use std::ops::Range;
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
    recording: Option<Recording>,
    last: Vec<Step>,
    playing: bool,
    saved: Library,
    load_error: Option<String>,
    file: PathBuf,
}
impl Global for Recorder {}

struct Recording {
    window: AnyWindowHandle,
    steps: Vec<Step>,
    view: WeakEntity<DocView>,
    /// The selection (UTF-16 tail and head) the steps leave in `view`; unknown after an action, which replay repeats.
    at: Option<(usize, usize)>,
    /// The text and selection before the next edit of `view`.
    before: Option<(Rope, Range<usize>)>,
    /// Edits before the next key come from a recorded action.
    acting: bool,
    _keys: Subscription,
}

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
        .is_some_and(|r| !r.playing && r.recording.as_ref().is_some_and(|rec| rec.window == window.window_handle()))
        && !view.read_only
        && !crate::vim::enabled(cx)
        && view.focused(window, cx)
}

fn units(text: &Rope, bytes: usize) -> usize {
    text.offset_to_offset_utf16(bytes)
}

/// Records a selection change the steps so far do not explain, such as typing over an auto-closed bracket.
fn settle(view: &Entity<DocView>, cx: &mut App) {
    let state = view.read(cx).state.read(cx);
    let (text, selection, head) = (state.text().clone(), state.selected_range(), state.cursor());
    let tail = if head == selection.start { selection.end } else { selection.start };
    let now = (units(&text, tail), units(&text, head));
    let Some(rec) = cx.global_mut::<Recorder>().recording.as_mut() else { return };
    if rec.view != view.downgrade() {
        rec.view = view.downgrade();
        rec.at = None;
    }
    if let Some(at) = rec.at.filter(|at| *at != now) {
        let caret = at.1 as i64;
        rec.steps.push(Step::Move { tail: now.0 as i64 - caret, head: now.1 as i64 - caret });
    }
    rec.at = Some(now);
    rec.before = Some((text, selection));
    rec.acting = false;
}

pub(crate) fn edits(view: &DocView, event: &InputEditsEvent, window: &Window, cx: &mut Context<DocView>) {
    if !capturing(view, window, cx) {
        return;
    }
    let me = cx.weak_entity();
    let state = view.state.read(cx);
    let Some((last_edit, last)) = event.edits().last() else { return };
    // Changes made in one update (Undo puts back each change) arrive together: each edit is read from the
    // text it carries, and the input's selection belongs to the last event only.
    let now =
        (last.len() == state.text().len() && last == state.text()).then(|| (state.selected_range(), state.cursor()));
    let Some(rec) = cx.global_mut::<Recorder>().recording.as_mut() else { return };
    let mut before = rec.before.take().filter(|_| rec.view == me);
    rec.view = me;
    let end = last_edit.new_end_byte;
    if rec.acting {
        rec.before = Some((last.clone(), now.map_or(end..end, |(selection, _)| selection)));
        return;
    }
    let mut steps = Vec::new();
    // The last edit at the caret: its step and its start in the newest text.
    let mut at_caret = None;
    for (edit, after) in event.edits() {
        let (s, old, new) = (edit.start_byte, edit.old_end_byte, edit.new_end_byte);
        let shift = |at: usize| if at >= old { at - old + new } else { at.min(new) };
        match before.take() {
            Some((text, sel)) if text.len() + new == after.len() + old && old <= text.len() => {
                // An edit away from the caret (a completion's import, another caret) has no place at the caret
                // the macro is played at.
                if old < sel.start || s > sel.end {
                    at_caret = at_caret.map(|(i, start)| (i, shift(start)));
                    before = Some((after.clone(), shift(sel.start)..shift(sel.end)));
                    continue;
                }
                let start16 = units(&text, s) as i64;
                at_caret = Some((steps.len(), s));
                steps.push(Step::Edit {
                    start: start16 - units(&text, sel.start) as i64,
                    end: units(&text, old) as i64 - units(&text, sel.end) as i64,
                    text: after.slice(s..new).to_string(),
                    caret: (units(after, new) - units(after, s)) as i64,
                });
            }
            _ => steps.push(Step::Text(after.slice(s..new).to_string())),
        }
        before = Some((after.clone(), new..new));
    }
    let (selection, head) = match now {
        Some((selection, head)) => {
            if let Some((i, start)) = at_caret
                && let Some(Step::Edit { caret, .. }) = steps.get_mut(i)
            {
                *caret = units(last, head) as i64 - units(last, start.min(last.len())) as i64;
            }
            (selection, head)
        }
        None => {
            let selection = before.map_or(end..end, |(_, selection)| selection);
            (selection.clone(), selection.end)
        }
    };
    let caret = units(last, head);
    (rec.at, rec.before) = (Some((caret, caret)), Some((last.clone(), selection)));
    for step in steps {
        match (rec.steps.last_mut(), step) {
            (Some(Step::Edit { text, caret, .. }), Step::Edit { start: 0, end: 0, text: more, caret: moved })
                if *caret == text.encode_utf16().count() as i64 =>
            {
                text.push_str(&more);
                *caret += moved;
            }
            (_, step) => rec.steps.push(step),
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
                    && let Some(rec) = &mut cx.global_mut::<Recorder>().recording
                {
                    rec.steps.push(Step::Action(action.name().into()));
                    (rec.at, rec.acting) = (None, true);
                    // The action's edits are delivered after it, as queued events; settle once they are in.
                    let view = cx.entity();
                    cx.defer(move |cx| cx.defer(move |cx| settle(&view, cx)));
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
        && recorder.recording.as_ref().is_some_and(|rec| rec.window == window)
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
        // Before every key, while nothing is half applied.
        let keys = cx.intercept_keystrokes(|_, window, cx| {
            let view = cx.try_global::<Recorder>().and_then(|r| r.recording.as_ref()).and_then(|r| r.view.upgrade());
            if let Some(view) = view
                && capturing(view.read(cx), window, cx)
            {
                settle(&view, cx);
            }
        });
        let window = window.window_handle();
        let recording = Recording {
            window,
            steps: Vec::new(),
            view: doc.downgrade(),
            at: None,
            before: None,
            acting: false,
            _keys: keys,
        };
        cx.global_mut::<Recorder>().recording = Some(recording);
        settle(&doc, cx);
        self.notify(Level::Info, "Recording editor macro. Use Stop Recording Macro to finish.", cx);
    }

    pub(crate) fn stop_macro(&mut self, cx: &mut Context<Self>) {
        let view = cx.global::<Recorder>().recording.as_ref().and_then(|r| r.view.upgrade());
        if let Some(view) = view {
            settle(&view, cx);
        }
        let recorder = cx.global_mut::<Recorder>();
        let Some(Recording { steps, .. }) = recorder.recording.take() else {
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
            body: crate::locale::message("Delete “{name}” and its shortcut?", "name", &name),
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
        if let Some(rec) = &mut cx.global_mut::<Recorder>().recording
            && rec.window == window.window_handle()
        {
            rec.steps.extend(steps);
            (rec.at, rec.acting) = (None, true);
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
                    Step::Edit { start, end, text, caret } => state.update(cx, |s, cx| {
                        let (t, sel) = (s.text().clone(), s.selected_range());
                        let at = |base: usize, delta: i64| (base as i64 + delta).clamp(0, t.len_utf16() as i64);
                        let from = at(units(&t, sel.start), start);
                        let to = at(units(&t, sel.end), end).max(from);
                        let range = t.offset_utf16_to_offset(from as usize)..t.offset_utf16_to_offset(to as usize);
                        s.replace_text_in_ranges(&[(range, text)], window, cx);
                        let t = s.text().clone();
                        let caret = t.offset_utf16_to_offset((from + caret).clamp(0, t.len_utf16() as i64) as usize);
                        s.set_selected_range(caret..caret, cx);
                    }),
                    Step::Move { tail, head } => state.update(cx, |s, cx| {
                        let t = s.text().clone();
                        let caret = units(&t, s.cursor()) as i64;
                        let at = |delta: i64| {
                            t.offset_utf16_to_offset((caret + delta).clamp(0, t.len_utf16() as i64) as usize)
                        };
                        let (tail, head) = (at(tail), at(head));
                        s.set_selected_range_with_direction(tail.min(head)..tail.max(head), head < tail, cx);
                    }),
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
