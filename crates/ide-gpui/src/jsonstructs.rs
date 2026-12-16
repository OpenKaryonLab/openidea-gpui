//! Paste JSON as Structs: the clipboard's JSON in an editable field, the types inferred from it with a name each
//! (renaming one renames every use), the places the sample does not decide, the output option of the language
//! (serde for Rust) and a preview of the code that Insert adds to the file as one edit. The sample is read on the
//! background executor and a result that a later edit made stale is dropped. The conversion is [`crate::jsontypes`],
//! the language [`crate::jsonrust`].

use crate::dialog;
use crate::editor::DocView;
use crate::jsontypes::{self, Choice, JsonError, Lang, Picks, Tree, Why};
use crate::locale;
use crate::syntax::LineStyles;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::{HashMap, HashSet};

actions!(rust, [PasteJsonAsStructs]);

const MAX_PREFILL: usize = 1 << 20;

#[derive(Clone, Debug, PartialEq)]
pub enum JsonStructsEvent {
    Insert(String),
    Close,
}

impl EventEmitter<JsonStructsEvent> for JsonStructsDialog {}

pub struct JsonStructsDialog {
    lang: Box<dyn Lang>,
    choice: Option<Choice>,
    /// The checkbox of the language's option; it only counts when the language allows it.
    option: bool,
    /// The names the file the types go into already has, collected when the dialog opened.
    defined: HashSet<String>,
    json: Entity<TextareaState>,
    clipboard_empty: bool,
    tree: Option<Tree>,
    error: Option<JsonError>,
    /// One input per object of the tree, and the name each was suggested.
    names: Vec<Entity<InputState>>,
    suggested: Vec<String>,
    /// A parse is on its way: what is shown is of an older text.
    pending: bool,
    errors: Vec<Option<&'static str>>,
    /// What the user settled, by the suggested name of the type and the key of the field so that it survives a new
    /// reading of the sample; `picks` is the same by index into the tree.
    /// Each with what it was made for (see [`shape`]): a pick is dropped when that changes.
    chosen: HashMap<(String, String), (String, String)>,
    plain: HashMap<(String, String), String>,
    picks: Picks,
    /// The fields the language wants a type for, and those it would make a pointer.
    open: Vec<(usize, usize, &'static [&'static str])>,
    pointers: Vec<(usize, usize)>,
    notes: Vec<(String, &'static str)>,
    code: String,
    styles: Vec<LineStyles>,
    generation: u64,
    focus: FocusHandle,
}

/// What the dialog shows of a long preview or list of open fields; Insert adds all of the code.
const SHOWN_LINES: usize = 500;
const SHOWN_FLAGS: usize = 100;

fn why_text(why: Why) -> &'static str {
    match why {
        Why::Null => "only null",
        Why::EmptyList => "empty list",
        Why::Mixed => "mixed types",
        Why::DuplicateKey => "duplicate key, the last value is used",
        Why::EmptyObject => "empty object",
        Why::BigInteger => "integer beyond u64",
    }
}

impl JsonStructsDialog {
    pub fn new(
        lang: Box<dyn Lang>,
        existing: String,
        clipboard: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let json =
            cx.new(|cx| TextareaState::new(window, cx).auto_grow(6, 12).placeholder(locale::text("Paste JSON here")));
        cx.subscribe_in(&json, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) {
                this.reparse(window, cx);
            }
        })
        .detach();
        let clipboard_empty = lang.reads_clipboard() && clipboard.trim().is_empty();
        json.update(cx, |s, cx| s.set_value(clipboard, window, cx));
        let defined = lang.defined(&existing);
        let mut this = Self {
            choice: lang.option(),
            option: lang.option_default(),
            lang,
            defined,
            json,
            clipboard_empty,
            tree: None,
            error: None,
            names: Vec::new(),
            suggested: Vec::new(),
            pending: false,
            errors: Vec::new(),
            chosen: HashMap::new(),
            plain: HashMap::new(),
            picks: Picks::default(),
            open: Vec::new(),
            pointers: Vec::new(),
            notes: Vec::new(),
            code: String::new(),
            styles: Vec::new(),
            generation: 0,
            focus: cx.focus_handle(),
        };
        this.reparse(window, cx);
        this
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn json(&self) -> &Entity<TextareaState> {
        &self.json
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn error(&self) -> Option<&JsonError> {
        self.error.as_ref()
    }

    pub fn names(&self, cx: &App) -> Vec<String> {
        self.names.iter().map(|i| i.read(cx).value().trim().to_owned()).collect()
    }

    /// Whether Insert would write: the sample reads, every type has a good name, every field the language wants
    /// a type for has one, and there is code.
    pub fn ready(&self) -> bool {
        !self.pending
            && self.tree.is_some()
            && self.errors.iter().all(Option::is_none)
            && self.settled()
            && !self.code.is_empty()
    }

    fn settled(&self) -> bool {
        self.open.iter().all(|(i, n, _)| self.picks.choice.contains_key(&(*i, *n)))
    }

    /// The fields to settle, as `(type, field)` indexes with the types to choose from.
    pub fn open_fields(&self) -> &[(usize, usize, &'static [&'static str])] {
        &self.open
    }

    pub fn choose(&mut self, object: usize, field: usize, option: &str, cx: &mut Context<Self>) {
        if let Some(key) = self.key(object, field) {
            let shape = self.shape(object, field);
            self.chosen.insert(key, (inner(&shape).to_owned(), option.to_owned()));
            self.refresh(cx);
        }
    }

    pub fn toggle_plain(&mut self, object: usize, field: usize, cx: &mut Context<Self>) {
        if let Some(key) = self.key(object, field) {
            if self.plain.remove(&key).is_none() {
                let shape = self.shape(object, field);
                self.plain.insert(key, shape);
            }
            self.refresh(cx);
        }
    }

    /// What a pick of this field is about: the innermost type (an object by its suggested name, so that new
    /// numbering does not matter) and, for the pointer, whether the field is optional or null somewhere.
    fn shape(&self, object: usize, field: usize) -> String {
        let Some(tree) = &self.tree else { return String::new() };
        shape(tree, &tree.objects[object].fields[field])
    }

    fn key(&self, object: usize, field: usize) -> Option<(String, String)> {
        let f = self.tree.as_ref()?.objects.get(object)?.fields.get(field)?;
        Some((self.suggested.get(object)?.clone(), f.key.clone()))
    }

    /// The edit that adds `code` to `text` for a caret at `caret`.
    pub fn edit(&self, text: &str, caret: usize, code: &str) -> Vec<(std::ops::Range<usize>, String)> {
        self.lang.edit(text, caret, code)
    }

    pub fn option_on(&self) -> bool {
        self.option && self.choice.as_ref().is_some_and(|c| c.disabled.is_none())
    }

    pub fn rename(&mut self, index: usize, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.names.get(index).cloned() {
            input.update(cx, |s, cx| s.set_value(name.to_owned(), window, cx));
            self.refresh(cx);
        }
    }

    fn reparse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let text = self.json.read(cx).value().to_string();
        if text.trim().is_empty() {
            return self.adopt(None, window, cx);
        }
        self.pending = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_executor().spawn(async move { jsontypes::parse(&text) }).await;
            this.update_in(cx, |this, window, cx| {
                if this.generation == generation {
                    this.adopt(Some(result), window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn adopt(&mut self, result: Option<Result<Tree, JsonError>>, window: &mut Window, cx: &mut Context<Self>) {
        let old_names = self.names(cx);
        let old_suggested = self.suggested.clone();
        self.pending = false;
        self.error = None;
        self.tree = None;
        match result {
            Some(Ok(tree)) => {
                self.names.clear();
                let suggested = jsontypes::fit_names(&*self.lang, &self.defined, tree.objects.iter().map(|o| &o.name));
                for name in jsontypes::keep_renames(&old_suggested, &old_names, &suggested) {
                    let input = cx.new(|cx| {
                        let mut s = InputState::new(window, cx);
                        s.set_value(name, window, cx);
                        s
                    });
                    cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Change) {
                            this.refresh(cx);
                        }
                    })
                    .detach();
                    self.names.push(input);
                }
                self.suggested = suggested;
                self.tree = Some(tree);
            }
            // The inputs stay, hidden, so that a sample broken for a moment keeps the names edited.
            Some(Err(e)) => self.error = Some(e),
            None => {}
        }
        self.refresh(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let names = self.names(cx);
        self.open.clear();
        self.pointers.clear();
        self.picks = Picks::default();
        let mut shapes: HashMap<(String, String), String> = HashMap::new();
        if let Some(tree) = &self.tree {
            for (i, o) in tree.objects.iter().enumerate() {
                for (n, f) in o.fields.iter().enumerate() {
                    let key = (self.suggested[i].clone(), f.key.clone());
                    let now = shape(tree, f);
                    let options = self.lang.choices(tree, jsontypes::innermost(&f.node.ty));
                    if !options.is_empty() {
                        self.open.push((i, n, options));
                    }
                    let pick =
                        self.chosen.get(&key).filter(|(made, c)| made == inner(&now) && options.contains(&c.as_str()));
                    if let Some((_, pick)) = pick {
                        self.picks.choice.insert((i, n), pick.clone());
                    }
                    let picked = pick.map(|(_, p)| p.as_str());
                    if self.lang.pointer(tree, f, picked) {
                        self.pointers.push((i, n));
                        if self.plain.get(&key).is_some_and(|made| *made == now) {
                            self.picks.plain.insert((i, n));
                        }
                    }
                    shapes.insert(key, now);
                }
            }
        }
        self.chosen.retain(|k, (made, _)| shapes.get(k).is_none_or(|now| inner(now) == made.as_str()));
        self.plain.retain(|k, made| shapes.get(k).is_none_or(|now| *now == *made));
        let declared = |i: usize| self.tree.as_ref().is_none_or(|t| self.lang.declares(t, &self.picks, i));
        let mut count: HashMap<&str, usize> = HashMap::new();
        for n in names.iter().enumerate().filter(|(i, _)| declared(*i)).map(|(_, n)| n) {
            *count.entry(n.as_str()).or_default() += 1;
        }
        self.errors = names
            .iter()
            .enumerate()
            .map(|(i, n)| {
                declared(i)
                    .then(|| {
                        self.lang
                            .name_error(n, &self.defined)
                            .or_else(|| (count[n.as_str()] > 1).then_some("Used by another type here"))
                    })
                    .flatten()
            })
            .collect();
        self.notes = self.tree.as_ref().map(|t| self.lang.notes(t, &names)).unwrap_or_default();
        self.code = match &self.tree {
            Some(tree) => self.lang.render_with(tree, &names, self.option_on(), &self.picks),
            None => String::new(),
        };
        let lines: Vec<String> = self.code.lines().take(SHOWN_LINES).map(str::to_owned).collect();
        self.styles = crate::syntax::line_styles(self.lang.syntax(), &lines, cx);
        cx.notify();
    }

    pub fn submit(&mut self, cx: &mut Context<Self>) {
        if self.ready() {
            cx.emit(JsonStructsEvent::Insert(self.code.clone()));
        }
    }
}

impl Render for JsonStructsDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let order = self.tree.as_ref().map(jsontypes::order).unwrap_or_default();
        let types: Vec<AnyElement> = order
            .into_iter()
            .map(|i| {
                let error = self.errors.get(i).copied().flatten();
                div()
                    .id(("json-structs-type", i))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(220.))
                            .debug_selector(move || format!("json-structs-name-{i}"))
                            .child(Input::new(&self.names[i]).small()),
                    )
                    .children(error.map(|e| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(metrics::fs_small())
                            .text_color(p.danger)
                            .child(locale::text(e))
                    }))
                    .into_any_element()
            })
            .collect();
        let flags: Vec<AnyElement> = self
            .tree
            .iter()
            .flat_map(|t| &t.flags)
            .map(|f| format!("{}: {}", f.path, locale::text(why_text(f.why))))
            .take(SHOWN_FLAGS)
            .chain(self.notes.iter().map(|(path, why)| format!("{path}: {}", locale::text(why))))
            .enumerate()
            .map(|(n, text)| {
                dialog::list_row(("json-structs-flag", n), text, Vec::new(), cx).flex_none().into_any_element()
            })
            .collect();
        let more = |n: usize, source: &str| {
            (n > 0).then(|| {
                dialog::hint(locale::message(source, "count", &n.to_string()), cx).flex_none().into_any_element()
            })
        };
        let more_flags =
            more(self.tree.iter().map(|t| t.flags.len()).sum::<usize>().saturating_sub(SHOWN_FLAGS), "{count} more");
        let more_lines = more(self.code.lines().count().saturating_sub(SHOWN_LINES), "{count} more lines");
        let weak = cx.entity().downgrade();
        let names = self.names(cx);
        let path = |i: usize, n: usize| {
            let key = self.tree.as_ref().map(|t| t.objects[i].fields[n].key.as_str()).unwrap_or_default();
            format!("{}.{key}", names[i])
        };
        let chooser: Vec<AnyElement> = self
            .open
            .iter()
            .map(|&(i, n, options)| {
                let picked = self.picks.choice.get(&(i, n));
                let id = (i << 16) | n;
                let chips = options.iter().enumerate().map(|(k, option)| {
                    div().debug_selector(move || format!("json-structs-choice-{i}-{n}-{k}")).child(
                        Button::new(("json-structs-choice", id * 16 + k))
                            .small()
                            .label(*option)
                            .when(picked.is_some_and(|p| p.as_str() == *option), |b| b.primary())
                            .on_click(cx.listener(move |this, _, _, cx| this.choose(i, n, option, cx))),
                    )
                });
                div()
                    .id(("json-structs-open", id))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(220.)).truncate().child(path(i, n)))
                    .children(chips)
                    .into_any_element()
            })
            .collect();
        let plains: Vec<AnyElement> = self
            .pointers
            .iter()
            .map(|&(i, n)| {
                let weak = weak.clone();
                let plain = self.picks.plain.contains(&(i, n));
                Checkbox::new(("json-structs-plain", (i << 16) | n))
                    .label(path(i, n))
                    .checked(plain)
                    .on_change(move |_, _, cx| {
                        weak.update(cx, |this, cx| this.toggle_plain(i, n, cx)).ok();
                    })
                    .into_any_element()
            })
            .collect();
        let option = self.choice.as_ref().map(|c| {
            let enabled = c.disabled.is_none();
            div()
                .id("json-structs-option")
                .debug_selector(|| "json-structs-option".to_owned())
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_none()
                .when(!enabled, |d| d.opacity(0.5))
                .when_some(c.disabled, |d, reason| d.tooltip(theme::tooltip(locale::text(reason))))
                .child(
                    Checkbox::new("json-structs-option-box")
                        .label(locale::text(c.label))
                        .checked(enabled && self.option)
                        .disabled(!enabled)
                        .on_change(move |_, _, cx| {
                            weak.update(cx, |this, cx| {
                                this.option = !this.option;
                                this.refresh(cx);
                            })
                            .ok();
                        }),
                )
        });
        let preview = div()
            .id("json-structs-preview")
            .debug_selector(|| "json-structs-preview".to_owned())
            .flex_none()
            .min_h(px(80.))
            .max_h(px(240.))
            .overflow_y_scroll()
            .border_1()
            .border_color(p.border)
            .rounded(metrics::control_radius())
            .font_family(theme::CODE_FONT)
            .children(self.code.lines().take(SHOWN_LINES).enumerate().map(|(n, line)| {
                let text = if line.is_empty() { " ".to_owned() } else { line.to_owned() };
                div()
                    .px_2()
                    .bg(p.diff_inserted_stripe.opacity(0.18))
                    .child(StyledText::new(text).with_highlights(self.styles.get(n).cloned().unwrap_or_default()))
            }))
            .children(more_lines);
        let body = div()
            .id("json-structs-body")
            .flex()
            .flex_col()
            .gap_2()
            .max_h(px(560.))
            .overflow_y_scroll()
            .child(dialog::heading(locale::text("JSON sample"), cx).flex_none())
            .child(
                div()
                    .flex_none()
                    .debug_selector(|| "json-structs-json".to_owned())
                    .border_1()
                    .border_color(p.border)
                    .rounded(metrics::control_radius())
                    .p_1()
                    .child(Textarea::new(&self.json)),
            )
            .when(self.clipboard_empty && self.json.read(cx).value().is_empty(), |d| {
                d.child(dialog::hint(locale::text("The clipboard has no text."), cx).flex_none())
            })
            .children(self.error.as_ref().map(|e| {
                let text = format!(
                    "{} ({} {}, {} {})",
                    locale::text(&e.message),
                    locale::text("line"),
                    e.line,
                    locale::text("column"),
                    e.column
                );
                div().flex_none().debug_selector(|| "json-structs-error".to_owned()).text_color(p.danger).child(text)
            }))
            .when(!types.is_empty(), |d| {
                d.child(dialog::heading(locale::text("Types"), cx).flex_none()).children(types)
            })
            .when(!flags.is_empty(), |d| {
                d.child(dialog::heading(locale::text("Not decided by the sample"), cx).flex_none())
                    .children(flags)
                    .children(more_flags)
            })
            .when(!chooser.is_empty(), |d| {
                d.child(dialog::heading(locale::text("Choose a type"), cx).flex_none()).children(chooser)
            })
            .when(!self.settled(), |d| {
                d.child(dialog::hint(locale::text("Insert needs a type for every field above."), cx).flex_none())
            })
            .when(!plains.is_empty(), |d| {
                d.child(dialog::heading(locale::text("Keep as a plain value, not a pointer"), cx).flex_none())
                    .children(plains)
            })
            .when(self.tree.is_some() && !self.pending && self.code.is_empty(), |d| {
                d.child(dialog::hint(locale::text("Nothing to generate from this sample."), cx).flex_none())
            })
            .children(option)
            .when(!self.code.is_empty(), |d| {
                d.child(dialog::heading(locale::text("Preview"), cx).flex_none()).child(preview)
            });
        let buttons = vec![
            div()
                .debug_selector(|| "json-structs-cancel".to_owned())
                .child(
                    Button::new("json-structs-cancel")
                        .small()
                        .label(locale::text("Cancel"))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(JsonStructsEvent::Close))),
                )
                .into_any_element(),
            div()
                .debug_selector(|| "json-structs-insert".to_owned())
                .child(
                    Button::new("json-structs-insert")
                        .small()
                        .primary()
                        .label(locale::text("Insert"))
                        .disabled(!self.ready())
                        .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                )
                .into_any_element(),
        ];
        let weak = cx.entity().downgrade();
        dialog::modal(
            "json-structs",
            locale::text(self.lang.title()),
            px(680.),
            &self.focus,
            body,
            buttons,
            move |_, cx| {
                weak.update(cx, |_, cx| cx.emit(JsonStructsEvent::Close)).ok();
            },
            cx,
        )
    }
}

/// The innermost type of a [`shape`].
fn inner(shape: &str) -> &str {
    shape.split('|').next().unwrap_or_default()
}

fn shape(tree: &Tree, f: &jsontypes::Field) -> String {
    let inner = match jsontypes::innermost(&f.node.ty) {
        jsontypes::Ty::Object(i) => format!("object {}", tree.objects[*i].name),
        jsontypes::Ty::Uint(_) => "uint".to_owned(),
        jsontypes::Ty::Big(_) => "big".to_owned(),
        other => format!("{other:?}"),
    };
    format!("{inner}|{}|{}", f.optional, f.node.nullable)
}

/// Paste JSON as Structs on the active editor `view`, for the language `lang`: the sample starts as the clipboard's
/// text, or as the selection when the language says so and it is JSON (up to 1 MiB). Insert asks the language for the
/// edit against the buffer and caret as they are then, and makes it one undoable edit.
pub fn open(
    ws: &mut Workspace,
    view: Entity<DocView>,
    lang: Box<dyn Lang>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let existing = view.read(cx).text(cx);
    let sample = if lang.reads_clipboard() {
        cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default()
    } else {
        let range = view.read(cx).state.read(cx).selected_range();
        let selected = existing.get(range).unwrap_or_default();
        let json = selected.len() <= MAX_PREFILL && jsontypes::parse(selected).is_ok();
        if json { selected.to_owned() } else { String::new() }
    };
    let dialog = cx.new(|cx| JsonStructsDialog::new(lang, existing, sample, window, cx));
    cx.subscribe_in(&dialog, window, move |ws, d, event: &JsonStructsEvent, window, cx| {
        let edit = match event {
            JsonStructsEvent::Insert(code) => {
                let v = view.read(cx);
                let (text, caret) = (v.text(cx), v.state.read(cx).cursor());
                Some(d.read(cx).edit(&text, caret, code))
            }
            JsonStructsEvent::Close => None,
        };
        ws.close_dialog(window, cx);
        if let Some(edits) = edit {
            view.update(cx, |v, cx| v.replace_texts(edits, window, cx));
        }
    })
    .detach();
    let focus = dialog.read(cx).focus_handle();
    let json = dialog.read(cx).json().clone();
    ws.show_dialog(dialog.into(), Some(focus), window, cx);
    json.update(cx, |s, cx| s.focus(window, cx));
}
