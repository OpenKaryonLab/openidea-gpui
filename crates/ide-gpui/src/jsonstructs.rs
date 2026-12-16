//! Paste JSON as Structs: the clipboard's JSON in an editable field, the types inferred from it with a name each
//! (renaming one renames every use), the places the sample does not decide, the output option of the language
//! (serde for Rust) and a preview of the code that Insert adds to the file as one edit. The sample is read on the
//! background executor and a result that a later edit made stale is dropped. The conversion is [`crate::jsontypes`],
//! the language [`crate::jsonrust`].

use crate::dialog;
use crate::editor::DocView;
use crate::jsontypes::{self, Choice, JsonError, Lang, Tree, Why};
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
        let clipboard_empty = clipboard.trim().is_empty();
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

    /// Whether Insert would write: the sample reads, every type has a good name, and there is code.
    pub fn ready(&self) -> bool {
        !self.pending && self.tree.is_some() && self.errors.iter().all(Option::is_none) && !self.code.is_empty()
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
        let mut count: HashMap<&str, usize> = HashMap::new();
        for n in &names {
            *count.entry(n.as_str()).or_default() += 1;
        }
        self.errors = names
            .iter()
            .map(|n| {
                self.lang
                    .name_error(n, &self.defined)
                    .or_else(|| (count[n.as_str()] > 1).then_some("Used by another type here"))
            })
            .collect();
        self.code = match &self.tree {
            Some(tree) => self.lang.render(tree, &names, self.option_on()),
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
            .take(SHOWN_FLAGS)
            .enumerate()
            .map(|(n, f)| {
                let text = format!("{}: {}", f.path, locale::text(why_text(f.why)));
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
            locale::text("Paste JSON as Structs"),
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

/// Paste JSON as Structs on the active editor `view`, for the language `lang`. Insert recomputes the place from
/// the buffer and caret as they are then, and adds the code as one undoable edit.
pub fn open(
    ws: &mut Workspace,
    view: Entity<DocView>,
    lang: Box<dyn Lang>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let existing = view.read(cx).text(cx);
    let clipboard = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
    let dialog = cx.new(|cx| JsonStructsDialog::new(lang, existing, clipboard, window, cx));
    cx.subscribe_in(&dialog, window, move |ws, _, event: &JsonStructsEvent, window, cx| {
        ws.close_dialog(window, cx);
        if let JsonStructsEvent::Insert(code) = event {
            view.update(cx, |v, cx| {
                let text = v.text(cx);
                let caret = v.state.read(cx).cursor();
                let (at, add) = jsontypes::insertion(&text, caret, code);
                v.replace_text(at..at, add, window, cx);
            });
        }
    })
    .detach();
    let focus = dialog.read(cx).focus_handle();
    let json = dialog.read(cx).json().clone();
    ws.show_dialog(dialog.into(), Some(focus), window, cx);
    json.update(cx, |s, cx| s.focus(window, cx));
}
