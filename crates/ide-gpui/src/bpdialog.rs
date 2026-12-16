//! The Breakpoints dialog (cmd-shift-F8): line breakpoints, Java exception breakpoints on chosen classes, function
//! breakpoints (added here by name), watchpoints (added from Variables), then the exception filters of the live
//! sessions.

use crate::backend::Backend;
use crate::breakpoints::Breakpoints;
use crate::debug::Debugger;
use crate::lsp::Intel;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::Pos;
use ide_dap::SessionExceptionFilters;
use ide_host::ops;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

type EditBreakpoint = Rc<dyn Fn(PathBuf, u32, &mut Window, &mut App)>;

pub struct BreakpointsDialog {
    debugger: Entity<Debugger>,
    breakpoints: Entity<Breakpoints>,
    intel: Entity<Intel>,
    filters: Vec<SessionExceptionFilters>,
    edit: EditBreakpoint,
    /// The Java exception breakpoint form: class, class filters, and the entry it edits.
    pub class_input: Entity<InputState>,
    pub filter_input: Entity<InputState>,
    editing: Option<String>,
    /// The name of a function breakpoint to add (Enter adds it).
    function: Entity<InputState>,
    _observe: [Subscription; 3],
}

impl BreakpointsDialog {
    /// Whether the key focus is in the function field, where Enter adds a breakpoint.
    pub fn typing(&self, window: &Window, cx: &App) -> bool {
        self.function.read(cx).focus_handle(cx).is_focused(window)
    }

    pub fn new(
        debugger: Entity<Debugger>,
        backend: Backend,
        breakpoints: Entity<Breakpoints>,
        intel: Entity<Intel>,
        edit: impl Fn(PathBuf, u32, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let class_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::locale::text("Exception class, e.g. java.lang.NullPointerException"))
        });
        let filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::locale::text("Thrown in, e.g. com.acme.* -com.acme.test.*"))
        });
        let function =
            cx.new(|cx| InputState::new(window, cx).placeholder(crate::locale::text("Function name, such as main")));
        let add = breakpoints.clone();
        let on_enter = cx.subscribe_in(&function, window, move |_, input, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                let name = input.read(cx).value().to_string();
                add.update(cx, |b, cx| b.add_function(&name, cx));
                input.update(cx, |i, cx| i.set_value("", window, cx));
            }
        });
        let observe =
            [cx.observe(&breakpoints, |_, _, cx| cx.notify()), cx.observe(&debugger, |_, _, cx| cx.notify()), on_enter];
        let task = backend.call_trusted(cx, |host, w| async move { ops::debug::debug_exception_filters(&host, &w) });
        cx.spawn(async move |this, cx| {
            if let Ok(filters) = task.await {
                this.update(cx, |this, cx| {
                    this.filters = filters;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        Self {
            debugger,
            breakpoints,
            intel,
            filters: Vec::new(),
            edit: Rc::new(edit),
            class_input,
            filter_input,
            editing: None,
            function,
            _observe: observe,
        }
    }

    /// Adds the form's breakpoint, or saves it into the entry being edited; the form empties.
    pub fn submit_exception(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let class = self.class_input.read(cx).value().trim().to_owned();
        if class.is_empty() {
            return;
        }
        let filters = self.filter_input.read(cx).value().to_string();
        // The entry being edited may have been removed meanwhile: the form then adds a new one.
        let editing =
            self.editing.take().filter(|id| self.breakpoints.read(cx).exceptions().iter().any(|e| &e.id == id));
        match editing {
            Some(id) => self.breakpoints.update(cx, |b, cx| {
                b.update_exception(
                    &id,
                    |e| {
                        let (include, exclude) = crate::breakpoints::parse_class_filters(&filters);
                        (e.class_name, e.class_filters, e.class_exclusion_filters) = (class, include, exclude);
                    },
                    cx,
                )
            }),
            None => {
                self.breakpoints.update(cx, |b, cx| b.add_exception(&class, &filters, cx));
            }
        }
        for input in [&self.class_input, &self.filter_input] {
            input.update(cx, |i, cx| i.set_value("", window, cx));
        }
        cx.notify();
    }

    /// Loads an entry into the form; submitting it saves there.
    pub fn edit_exception(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.breakpoints.read(cx).exceptions().iter().find(|e| e.id == id).cloned() else { return };
        let filters = crate::breakpoints::class_filters_text(&e);
        self.class_input.update(cx, |i, cx| i.set_value(e.class_name.clone(), window, cx));
        self.filter_input.update(cx, |i, cx| i.set_value(filters, window, cx));
        self.editing = Some(e.id);
        cx.notify();
    }

    pub fn filters(&self) -> &[SessionExceptionFilters] {
        &self.filters
    }

    fn enabled(&self, filter: &str, default: bool, cx: &App) -> bool {
        self.debugger.read(cx).exception_choices().get(filter).copied().unwrap_or(default)
    }
}

fn short(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

impl Render for BreakpointsDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let rows: Vec<_> = self.breakpoints.read(cx).all().map(|(p, b)| (p.to_path_buf(), b.clone())).collect();
        let heading = |text: &'static str, id: &'static str| {
            div().debug_selector(|| id.to_string()).font_weight(FontWeight::SEMIBOLD).child(crate::locale::text(text))
        };
        let lines = rows.into_iter().enumerate().map(|(i, (path, bp))| {
            let line = bp.line;
            let (toggle, remove, go, edit) =
                (self.breakpoints.clone(), self.breakpoints.clone(), self.intel.clone(), cx.entity().downgrade());
            let (toggle_path, remove_path, go_path, edit_path) =
                (path.clone(), path.clone(), path.clone(), path.clone());
            let detail = [
                bp.condition.as_deref().filter(|c| !c.is_empty()).map(|c| format!("if {c}")),
                bp.hit_condition
                    .as_deref()
                    .filter(|c| !c.is_empty())
                    .map(|c| crate::locale::message("hits {condition}", "condition", c)),
                bp.log_message
                    .as_deref()
                    .filter(|c| !c.is_empty())
                    .map(|c| crate::locale::message("log {message}", "message", c)),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ");
            div()
                .id(("bpd-line", i))
                .debug_selector(move || format!("bpd-line-{i}"))
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(Checkbox::new(("bpd-on", i)).checked(bp.enabled).on_click(move |_, _, cx| {
                    toggle.update(cx, |b, cx| b.update(&toggle_path, line, |b| b.enabled = !b.enabled, cx))
                }))
                .child(
                    div().id(("bpd-go", i)).cursor_pointer().child(format!("{}:{}", short(&path), line + 1)).on_click(
                        move |_, _, cx| {
                            let (p, pos) = (go_path.clone(), Pos::new(line, 0));
                            go.update(cx, |i, cx| i.open(p, Some(pos), cx))
                        },
                    ),
                )
                .child(div().flex_1().truncate().text_color(theme.muted_foreground).child(detail))
                .child(
                    div()
                        .id(("bpd-edit", i))
                        .cursor_pointer()
                        .child(crate::locale::text_in_context("button", "Edit"))
                        .on_click(move |_, window, cx| {
                            if let Some(open) = edit.upgrade().map(|this| this.read(cx).edit.clone()) {
                                open(edit_path.clone(), line, window, cx)
                            }
                        }),
                )
                .child(
                    div()
                        .id(("bpd-rm", i))
                        .debug_selector(move || format!("bpd-rm-{i}"))
                        .cursor_pointer()
                        .child("\u{00d7}")
                        .on_click(move |_, _, cx| remove.update(cx, |b, cx| b.remove(&remove_path, line, cx))),
                )
        });
        let empty = self.breakpoints.read(cx).all().next().is_none();
        let state_note = |state: Option<&crate::breakpoints::Verified>| {
            state
                .filter(|s| !s.ok)
                .map(|s| s.message.clone().unwrap_or_else(|| crate::locale::text("Not verified").to_string()))
        };
        let functions: Vec<AnyElement> = self
            .breakpoints
            .read(cx)
            .functions()
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let (toggle, remove, on) = (self.breakpoints.clone(), self.breakpoints.clone(), f.enabled);
                div()
                    .debug_selector(move || format!("bpd-function-{i}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        Checkbox::new(("bpd-function-on", i))
                            .checked(on)
                            .on_click(move |_, _, cx| toggle.update(cx, |b, cx| b.set_function_enabled(i, !on, cx))),
                    )
                    .child(div().child(f.name.clone()))
                    .child(div().flex_1().truncate().text_color(theme.warning).children(state_note(f.state.as_ref())))
                    .child(
                        div()
                            .id(("bpd-function-rm", i))
                            .debug_selector(move || format!("bpd-function-rm-{i}"))
                            .cursor_pointer()
                            .child("\u{00d7}")
                            .on_click(move |_, _, cx| remove.update(cx, |b, cx| b.remove_function(i, cx))),
                    )
                    .into_any_element()
            })
            .collect();
        let watchpoints: Vec<AnyElement> = self
            .breakpoints
            .read(cx)
            .watchpoints()
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let (toggle, remove, on) = (self.breakpoints.clone(), self.breakpoints.clone(), w.enabled);
                let when = match w.access.as_str() {
                    "read" => "when read",
                    "readWrite" => "when read or changed",
                    _ => "when changed",
                };
                div()
                    .debug_selector(move || format!("bpd-watch-{i}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        Checkbox::new(("bpd-watch-on", i))
                            .checked(on)
                            .on_click(move |_, _, cx| toggle.update(cx, |b, cx| b.set_watchpoint_enabled(i, !on, cx))),
                    )
                    .child(div().child(w.label.clone()))
                    .child(div().text_color(theme.muted_foreground).child(crate::locale::text(when)))
                    .child(div().flex_1().truncate().text_color(theme.warning).children(state_note(w.state.as_ref())))
                    .child(
                        div()
                            .id(("bpd-watch-rm", i))
                            .debug_selector(move || format!("bpd-watch-rm-{i}"))
                            .cursor_pointer()
                            .child("\u{00d7}")
                            .on_click(move |_, _, cx| remove.update(cx, |b, cx| b.remove_watchpoint(i, cx))),
                    )
                    .into_any_element()
            })
            .collect();
        let no_watchpoints = watchpoints.is_empty();
        let mut seen = BTreeSet::new();
        let exceptions: Vec<AnyElement> = self
            .filters
            .iter()
            .flat_map(|s| s.filters.iter())
            .filter(|f| seen.insert(f.filter.clone()))
            .enumerate()
            .map(|(i, f)| {
                let (id, on) = (f.filter.clone(), self.enabled(&f.filter, f.default, cx));
                div()
                    .debug_selector(move || format!("bpd-filter-{i}"))
                    .child(Checkbox::new(("bpd-filter", i)).label(f.label.clone()).checked(on).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let id = id.clone();
                            this.debugger.update(cx, |d, cx| d.set_exception_choice(&id, !on, cx))
                        },
                    )))
                    .into_any_element()
            })
            .collect();
        let classes: Vec<AnyElement> = self
            .breakpoints
            .read(cx)
            .exceptions()
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let id = e.id.clone();
                let toggle =
                    |key: &'static str, on: bool, which: fn(&mut ide_dap::ExceptionClassBreakpoint) -> &mut bool| {
                        let (b, id) = (self.breakpoints.clone(), id.clone());
                        Checkbox::new((key, i)).checked(on).on_click(move |_, _, cx| {
                            b.update(cx, |b, cx| b.update_exception(&id, |e| *which(e) = !on, cx))
                        })
                    };
                let filters = crate::breakpoints::class_filters_text(e);
                let (edit_id, remove, remove_id) = (id.clone(), self.breakpoints.clone(), id.clone());
                div()
                    .id(("bpd-class", i))
                    .debug_selector(move || format!("bpd-class-{i}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().debug_selector(move || format!("bpd-class-on-{i}")).child(toggle(
                        "bpd-class-on",
                        e.enabled,
                        |e| &mut e.enabled,
                    )))
                    .child(div().truncate().child(e.class_name.clone()))
                    .child(toggle("bpd-class-caught", e.caught, |e| &mut e.caught).label(crate::locale::text("Caught")))
                    .child(
                        toggle("bpd-class-uncaught", e.uncaught, |e| &mut e.uncaught)
                            .label(crate::locale::text("Uncaught")),
                    )
                    .child(div().flex_1().truncate().text_color(theme.muted_foreground).child(filters))
                    .child(
                        div()
                            .id(("bpd-class-edit", i))
                            .debug_selector(move || format!("bpd-class-edit-{i}"))
                            .cursor_pointer()
                            .child(crate::locale::text_in_context("button", "Edit"))
                            .on_click(
                                cx.listener(move |this, _, window, cx| this.edit_exception(&edit_id, window, cx)),
                            ),
                    )
                    .child(
                        div()
                            .id(("bpd-class-rm", i))
                            .debug_selector(move || format!("bpd-class-rm-{i}"))
                            .cursor_pointer()
                            .child("\u{00d7}")
                            .on_click(move |_, _, cx| remove.update(cx, |b, cx| b.remove_exception(&remove_id, cx))),
                    )
                    .into_any_element()
            })
            .collect();
        let form = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(div().flex_1().debug_selector(|| "bpd-class-input".into()).child(Input::new(&self.class_input)))
            .child(div().flex_1().debug_selector(|| "bpd-class-filters".into()).child(Input::new(&self.filter_input)))
            .child(
                div().debug_selector(|| "bpd-class-add".into()).child(
                    Button::new("bpd-class-add")
                        .label(crate::locale::text(if self.editing.is_some() { "Save" } else { "Add" }))
                        .on_click(cx.listener(|this, _, window, cx| this.submit_exception(window, cx))),
                ),
            );
        div()
            .id("bpd-body")
            .flex()
            .flex_col()
            .gap_2()
            .min_h(px(160.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .child(heading("Line breakpoints", "bpd-lines"))
            .when(empty, |d| {
                d.child(div().text_color(theme.muted_foreground).child(crate::locale::text("No breakpoints")))
            })
            .children(lines)
            .child(heading("Java exception breakpoints", "bpd-classes"))
            .children(classes)
            .child(form)
            .child(heading("Function breakpoints", "bpd-functions"))
            .children(functions)
            .child(div().debug_selector(|| "bpd-function-field".into()).child(Input::new(&self.function).small()))
            .child(heading("Watchpoints", "bpd-watchpoints"))
            .when(no_watchpoints, |d| {
                d.child(
                    div()
                        .debug_selector(|| "bpd-watch-hint".into())
                        .text_color(theme.muted_foreground)
                        .child(crate::locale::text("Right-click a variable in a paused session to add a watchpoint")),
                )
            })
            .children(watchpoints)
            .child(heading("Exception breakpoints", "bpd-exceptions"))
            .when(exceptions.is_empty(), |d| {
                d.child(
                    div()
                        .debug_selector(|| "bpd-exceptions-hint".into())
                        .text_color(theme.muted_foreground)
                        .child(crate::locale::text("Start a debug session to see exception breakpoints")),
                )
            })
            .children(exceptions)
            .children(
                self.debugger
                    .read(cx)
                    .exception_error()
                    .map(|e| e.to_owned())
                    .map(|e| div().text_color(theme.danger).child(e)),
            )
    }
}
