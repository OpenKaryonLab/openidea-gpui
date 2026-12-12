//! Flutter Property Editor. Only the Dart server interprets source code or applies edits.
use crate::editor::EditorArea;
use crate::lsp::{self, Slot};
use gpui_kit::component::{
    Sizable as _,
    button::Button,
    input::{Input, InputState},
};
use gpui_kit::*;
use ide_core::{DocId, Pos};
use ide_host::ops;
use ide_lsp::types::{ArgumentValue, EditableArgument, EditableArguments};

#[derive(Clone, Copy, Eq, PartialEq)]
struct Target {
    doc: DocId,
    version: u32,
    pos: Pos,
    len: usize,
}

pub struct Properties {
    editors: Entity<EditorArea>,
    target: Option<Target>,
    loaded: Option<EditableArguments>,
    inputs: Vec<Entity<InputState>>,
    slot: Slot,
    message: Option<String>,
    pending: bool,
    _editors: Subscription,
}

fn field_value(value: Option<&ArgumentValue>) -> String {
    match value {
        Some(ArgumentValue::Text(s)) => s.clone(),
        Some(ArgumentValue::Double(v)) => v.to_string(),
        Some(ArgumentValue::Int(v)) => v.to_string(),
        Some(ArgumentValue::Bool(v)) => v.to_string(),
        None => String::new(),
    }
}

pub fn parse_argument(arg: &EditableArgument, text: &str) -> Result<ArgumentValue, String> {
    let invalid = || format!("Expected a {} value for {}.", arg.kind, arg.name);
    match arg.kind.as_str() {
        "string" => Ok(ArgumentValue::Text(text.to_owned())),
        "int" => text.trim().parse().map(ArgumentValue::Int).map_err(|_| invalid()),
        "double" => {
            text.trim().parse::<f64>().ok().filter(|v| v.is_finite()).map(ArgumentValue::Double).ok_or_else(invalid)
        }
        "bool" => text.trim().parse().map(ArgumentValue::Bool).map_err(|_| invalid()),
        "enum" => {
            let options = arg.options.as_deref().unwrap_or_default();
            if options.iter().any(|opt| opt == text.trim()) {
                Ok(ArgumentValue::Text(text.trim().to_owned()))
            } else {
                Err(format!("Choose one of {}", options.join(", ")))
            }
        }
        _ => Err(invalid()),
    }
}

impl Properties {
    pub fn new(editors: Entity<EditorArea>, cx: &mut Context<Self>) -> Self {
        Self {
            _editors: cx.observe(&editors, |_, _, cx| cx.notify()),
            editors,
            target: None,
            loaded: None,
            inputs: Vec::new(),
            slot: Default::default(),
            message: None,
            pending: false,
        }
    }

    pub fn arguments(&self) -> Option<&EditableArguments> {
        self.loaded.as_ref()
    }

    fn current(&self, cx: &App) -> Option<Target> {
        let view = self.editors.read(cx).active()?.read(cx);
        if view.path.extension().is_none_or(|e| e != "dart") || view.provider.is_none() {
            return None;
        }
        let state = view.state.read(cx);
        let pos = lsp::pos_at(state.text(), state.cursor());
        Some(Target { doc: view.doc, version: view.sync_version(), pos, len: state.text().len() })
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let current = self.current(cx);
        if self.target == current {
            return;
        }
        self.target = current;
        self.inputs.clear();
        self.loaded = None;
        self.message = None;
        self.pending = false;
        let Some(target) = current else { return };
        let Some(provider) = self.editors.read(cx).active().and_then(|v| v.read(cx).provider.clone()) else {
            return;
        };
        self.pending = true;
        let request = provider.ask(&self.slot, target.len, cx, move |host, w, _, doc| async move {
            ops::lsp::lsp_editable_arguments(&host, &w, doc, target.pos).await
        });
        cx.spawn(async move |this, cx| {
            let response = request.await;
            this.update(cx, |this, cx| {
                if this.target != Some(target) {
                    return;
                }
                this.pending = false;
                match response {
                    Ok(arguments) => this.loaded = arguments,
                    Err(e) => this.message = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn edit(&mut self, index: usize, value: Option<&str>, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        let Some(target) = self.target.filter(|&t| self.current(cx) == Some(t)) else {
            return self.sync(cx);
        };
        let Some(arg) = self.loaded.as_ref().and_then(|args| args.arguments.get(index)) else {
            return;
        };
        if !arg.is_editable || (value.is_none() && !arg.is_nullable && arg.is_required) {
            return;
        }
        let value = match value.map(|text| parse_argument(arg, text)).transpose() {
            Ok(v) => v,
            Err(e) => {
                self.message = Some(e);
                return cx.notify();
            }
        };
        let Some(view) = self.editors.read(cx).active() else {
            return;
        };
        if view.read(cx).read_only || view.read(cx).sync_state(target.len) != Some(true) {
            return;
        }
        let Some(provider) = view.read(cx).provider.clone() else {
            return;
        };
        let name = arg.name.clone();
        self.pending = true;
        self.message = None;
        let request = provider.ask(&self.slot, target.len, cx, move |host, w, _, doc| async move {
            ops::lsp::lsp_edit_argument(&host, &w, doc, target.pos, name, value).await
        });
        cx.spawn(async move |this, cx| {
            let response = request.await;
            this.update(cx, |this, cx| {
                if this.target != Some(target) {
                    return;
                }
                this.pending = false;
                if let Err(e) = response {
                    this.message = Some(e.to_string());
                } else {
                    this.target = None;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

impl Render for Properties {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync(cx);
        let p = *crate::theme::palette(cx);
        let panel = div().id("flutter-properties").size_full().overflow_y_scroll().flex().flex_col().p_2().gap_2();
        let Some(info) = &self.loaded else {
            let empty = if self.pending { "Looking up widget…" } else { "Place the caret in a Flutter widget call." };
            return panel.child(self.message.clone().unwrap_or_else(|| empty.into())).child(
                Button::new("properties-refresh").small().label("Refresh").on_click(cx.listener(|this, _, _, cx| {
                    this.target = None;
                    cx.notify()
                })),
            );
        };
        if self.inputs.len() != info.arguments.len() {
            self.inputs = info
                .arguments
                .iter()
                .map(|arg| {
                    let value = field_value(arg.value.as_ref());
                    let placeholder =
                        arg.display_value.clone().unwrap_or_else(|| field_value(arg.default_value.as_ref()));
                    cx.new(|cx| InputState::new(window, cx).default_value(value).placeholder(placeholder))
                })
                .collect();
        }
        panel
            .child(div().font_weight(FontWeight::SEMIBOLD).child(info.name.clone().unwrap_or_else(|| "Widget".into())))
            .children(self.message.clone().map(|message| div().text_color(p.danger).child(message)))
            .children(info.arguments.iter().enumerate().map(|(index, arg)| {
                let mut row = div().flex_none().flex().flex_col().gap_1().child(format!("{} ({})", arg.name, arg.kind));
                if !arg.is_editable {
                    return row.child(
                        arg.not_editable_reason
                            .clone()
                            .or_else(|| arg.display_value.clone())
                            .unwrap_or_else(|| field_value(arg.value.as_ref())),
                    );
                }
                let field = self.inputs[index].clone();
                row = row.child(Input::new(&field).small());
                let mut buttons =
                    div().flex().gap_1().child(Button::new(("property-apply", index)).small().label("Apply").on_click(
                        cx.listener(move |this, _, _, cx| {
                            let value = field.read(cx).value().to_string();
                            this.edit(index, Some(&value), cx)
                        }),
                    ));
                if arg.has_argument && (!arg.is_required || arg.is_nullable) {
                    buttons = buttons.child(
                        Button::new(("property-clear", index))
                            .small()
                            .label("Clear")
                            .on_click(cx.listener(move |this, _, _, cx| this.edit(index, None, cx))),
                    );
                }
                row.child(buttons)
            }))
    }
}
