//! Change Signature and Extract Interface for Java and Kotlin, Extract Superclass for Kotlin (`ChangeSignatureDialog.tsx`, `ExtractInterfaceDialog.tsx`):
//! the host reads the method or class at the caret, a card over the editor edits what the web dialog edits, the host checks
//! the change and computes the edit, problems are confirmed first (`confirmation` token) and the edit is applied as one
//! change. Introduce Parameter and Introduce Property for Kotlin use a card of the same kind.
//! A Python function gets the same card reduced to name and default value; its Preview lists every changed line of the
//! project and what was left for the user, and Refactor applies the edit the host computed.

use crate::editor::DocView;
use crate::prompt::{Choice, Level, Prompt};
use crate::pullup::{conflicts, fatal};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::Range as PosRange;
use ide_core::{TextEdit, WorkspaceEdit};
use ide_lsp::types::{
    ExtractInterfaceInfo, KotlinIntroduceInfo, MethodSignature, ServerRefactored, SignatureParameter,
};

pub struct ParamRow {
    pub kind: Entity<InputState>,
    pub name: Entity<InputState>,
    pub default: Entity<InputState>,
    pub original: i32,
    pub up: FocusHandle,
    pub down: FocusHandle,
}

pub struct SignatureCard {
    pub info: MethodSignature,
    pub name: Entity<InputState>,
    pub returns: Entity<InputState>,
    pub params: Vec<ParamRow>,
    pub delegate: bool,
    /// A Kotlin function: the default column holds the declaration's default values, and there is no delegate.
    pub kotlin: bool,
    /// A Python function: rows are name and default value, the annotation is shown but not edited.
    pub python: bool,
    /// A Go function: gopls only reorders and removes parameters, so nothing is typed.
    pub go: bool,
    /// The project-wide changes of a Python signature, shown before they are applied.
    pub preview: Option<Preview>,
    /// The Python preview takes the keyboard: Enter applies, Escape closes.
    pub focus: FocusHandle,
    pub error: Option<String>,
    pub busy: bool,
    at: usize,
}

/// What a Python Change Signature would do: the edit as computed, and what to show of it.
pub struct Preview {
    pub edit: WorkspaceEdit,
    pub files: Vec<PreviewFile>,
    /// Warnings and calls that were not updated and are left to review by hand.
    pub notes: Vec<String>,
    /// Changed lines past the cap that are not listed.
    pub more: usize,
}

pub struct PreviewFile {
    pub path: String,
    pub lines: Vec<ChangedLine>,
}

pub struct ChangedLine {
    /// 1-based.
    pub line: u32,
    pub old: String,
    pub new: String,
}

/// Introduce Parameter (`property` false) or Introduce Property for the selected Kotlin expression.
pub struct IntroduceCard {
    pub info: KotlinIntroduceInfo,
    pub property: bool,
    pub name: Entity<InputState>,
    pub kind: Entity<InputState>,
    pub error: Option<String>,
    pub busy: bool,
    range: PosRange,
}

/// Extract Interface, or Extract Superclass (Kotlin) when `superclass` is set: the members move to the new class.
pub struct InterfaceCard {
    pub info: ExtractInterfaceInfo,
    pub superclass: bool,
    pub name: Entity<InputState>,
    pub package: usize,
    scroll: ScrollHandle,
    pub checked: Vec<bool>,
    pub error: Option<String>,
    pub busy: bool,
    at: usize,
}

fn input(text: &str, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).default_value(text.to_owned()))
}

// Java sends a serialized destination object. Keep it intact for java/getRefactorEdit.
fn package_label(pkg: &str) -> String {
    let value = serde_json::from_str::<serde_json::Value>(pkg).unwrap_or_else(|_| pkg.into());
    ["displayName", "name"]
        .into_iter()
        .filter_map(|key| value.get(key)?.as_str())
        .chain(value.as_str())
        .find(|name| !name.trim().is_empty())
        .unwrap_or("(default package)")
        .to_owned()
}

/// The folder of a package whose name another source folder has too.
fn package_folder(packages: &[String], i: usize) -> Option<String> {
    let label = package_label(&packages[i]);
    if packages.iter().filter(|p| package_label(p) == label).count() < 2 {
        return None;
    }
    let value = serde_json::from_str::<serde_json::Value>(&packages[i]).ok()?;
    Some(value.get("path")?.as_str()?.to_owned())
}

/// The package of the class itself, as jdtls marks it.
fn own_package(packages: &[String]) -> usize {
    let own = |pkg: &String| {
        serde_json::from_str::<serde_json::Value>(pkg).is_ok_and(|v| v["isParentOfSelectedFile"] == true)
    };
    packages.iter().position(own).unwrap_or(0)
}

fn is_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

impl SignatureCard {
    pub fn new(info: MethodSignature, at: usize, window: &mut Window, cx: &mut App) -> Self {
        let params = info
            .parameters
            .iter()
            .map(|p| ParamRow {
                kind: input(&p.type_name, window, cx),
                name: input(&p.name, window, cx),
                default: input(&p.default_value, window, cx),
                original: p.original_index,
                up: cx.focus_handle(),
                down: cx.focus_handle(),
            })
            .collect();
        let name = input(&info.method_name, window, cx);
        let (go, focus) = (info.method_identifier == "go", cx.focus_handle());
        if go {
            window.focus(&focus, cx);
        } else {
            name.update(cx, |s, cx| s.focus(window, cx));
        }
        Self {
            name,
            returns: input(&info.return_type, window, cx),
            params,
            kotlin: info.method_identifier == "kotlin",
            python: info.method_identifier == "python",
            go,
            preview: None,
            focus,
            info,
            delegate: false,
            error: None,
            busy: false,
            at,
        }
    }

    /// The signature as edited, or why it cannot be sent.
    pub fn signature(&self, cx: &App) -> Result<MethodSignature, String> {
        let text = |e: &Entity<InputState>| e.read(cx).value().trim().to_owned();
        let (name, returns) = (text(&self.name), text(&self.returns));
        if !is_name(&name) {
            return Err("Method name is not a valid identifier".into());
        }
        if self.python {
            return self.python_signature(name, cx);
        }
        if self.go {
            let kept = self.params.iter().filter_map(|p| self.info.parameters.get(usize::try_from(p.original).ok()?));
            return Ok(MethodSignature { parameters: kept.cloned().collect(), ..self.info.clone() });
        }
        if returns.is_empty() {
            return Err("Return type is not specified".into());
        }
        let mut seen = std::collections::HashSet::new();
        let mut parameters = Vec::new();
        for p in &self.params {
            let (kind, pname, default) = (text(&p.kind), text(&p.name), text(&p.default));
            if kind.is_empty() {
                return Err("Parameter type is not specified".into());
            }
            if !is_name(&pname) {
                return Err("Parameter name is not a valid identifier".into());
            }
            if !seen.insert(pname.clone()) {
                return Err("Duplicate parameter name".into());
            }
            if p.original < 0 && default.is_empty() {
                return Err("Default value is not specified for a new parameter".into());
            }
            if self.kotlin && !balanced(&default) {
                return Err(format!("The default value of {pname} is not a complete expression"));
            }
            parameters.push(SignatureParameter {
                type_name: kind,
                name: pname,
                default_value: default,
                original_index: p.original,
            });
        }
        Ok(MethodSignature { method_name: name, return_type: returns, parameters, ..self.info.clone() })
    }

    /// The Python rows: `*`, `/`, `*args` and `**kwargs` are rows too, so the host makes the checks.
    fn python_signature(&self, name: String, cx: &App) -> Result<MethodSignature, String> {
        let text = |e: &Entity<InputState>| e.read(cx).value().trim().to_owned();
        let mut parameters = Vec::new();
        for p in &self.params {
            let pname = text(&p.name);
            if pname.is_empty() {
                return Err("Parameter name is not specified".into());
            }
            parameters.push(SignatureParameter {
                type_name: text(&p.kind),
                name: pname,
                default_value: text(&p.default),
                original_index: p.original,
            });
        }
        Ok(MethodSignature { method_name: name, parameters, ..self.info.clone() })
    }

    /// The declaration as it will read: `fun total(qty: Int = 1): Int` in Kotlin, `int total(int qty)` in Java.
    pub fn preview(&self, cx: &App) -> String {
        let text = |e: &Entity<InputState>| e.read(cx).value().trim().to_owned();
        let params: Vec<String> = self
            .params
            .iter()
            .map(|p| {
                let (kind, name, default) = (text(&p.kind), text(&p.name), text(&p.default));
                match (self.kotlin, default.is_empty()) {
                    (true, true) => format!("{name}: {kind}"),
                    (true, false) => format!("{name}: {kind} = {default}"),
                    (false, _) if self.go => format!("{name} {kind}"),
                    (false, _) => format!("{kind} {name}"),
                }
            })
            .collect();
        let (name, returns) = (text(&self.name), text(&self.returns));
        if self.python {
            let params: Vec<String> = self
                .params
                .iter()
                .map(|p| {
                    let (annotation, name, default) = (text(&p.kind), text(&p.name), text(&p.default));
                    match (annotation.is_empty(), default.is_empty()) {
                        (true, true) => name,
                        (true, false) => format!("{name}={default}"),
                        (false, true) => format!("{name}: {annotation}"),
                        (false, false) => format!("{name}: {annotation} = {default}"),
                    }
                })
                .collect();
            let arrow = match self.info.return_type.as_str() {
                "" => String::new(),
                returns => format!(" -> {returns}"),
            };
            return format!("def {name}({}){arrow}:", params.join(", "));
        }
        if self.go {
            return format!("func {name}({}) {returns}", params.join(", ")).trim_end().to_owned();
        }
        if self.kotlin {
            let returns = if returns.is_empty() || returns == "Unit" { String::new() } else { format!(": {returns}") };
            format!("fun {name}({}){returns}", params.join(", "))
        } else {
            format!("{returns} {name}({})", params.join(", "))
        }
    }

    /// Moves parameter `i` one place up (`up`) or down; false at either end.
    pub fn move_param(&mut self, i: usize, up: bool) -> bool {
        let j = if up { i.checked_sub(1) } else { Some(i + 1) };
        match j.filter(|j| *j < self.params.len() && i < self.params.len()) {
            Some(j) => {
                self.params.swap(i, j);
                true
            }
            None => false,
        }
    }
}

/// Whether brackets and quotes close in `s`, so a default value can be put in a call.
fn balanced(s: &str) -> bool {
    let mut stack = Vec::new();
    let mut quote = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(_), '\\') => {
                chars.next();
            }
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '[' | '{') => stack.push(c),
            (None, ')') if stack.pop() != Some('(') => return false,
            (None, ']') if stack.pop() != Some('[') => return false,
            (None, '}') if stack.pop() != Some('{') => return false,
            _ => {}
        }
    }
    stack.is_empty() && quote.is_none()
}

impl IntroduceCard {
    pub fn new(info: KotlinIntroduceInfo, property: bool, range: PosRange, window: &mut Window, cx: &mut App) -> Self {
        let name = input(&info.suggested_name, window, cx);
        let kind = input(info.type_name.as_deref().unwrap_or(""), window, cx);
        name.update(cx, |s, cx| s.focus(window, cx));
        Self { info, property, name, kind, error: None, busy: false, range }
    }

    /// Why the expression cannot become what the card introduces.
    pub fn refused(&self) -> Option<&str> {
        if self.property { self.info.property_error.as_deref() } else { self.info.parameter_error.as_deref() }
    }
}

impl InterfaceCard {
    pub fn new(info: ExtractInterfaceInfo, at: usize, superclass: bool, window: &mut Window, cx: &mut App) -> Self {
        let name = if superclass { format!("Abstract{}", info.class_name) } else { format!("I{}", info.class_name) };
        let name = input(&name, window, cx);
        name.update(cx, |s, cx| s.focus(window, cx));
        let (package, scroll) = (own_package(&info.packages), ScrollHandle::new());
        scroll.scroll_to_item(package);
        Self {
            name,
            superclass,
            checked: vec![false; info.members.len()],
            package,
            scroll,
            info,
            error: None,
            busy: false,
            at,
        }
    }
}

/// The lines `edits` change in `text`: each touched line (or run of lines) before and after, in file order.
pub fn changed_lines(text: &str, edits: &[TextEdit]) -> Vec<ChangedLine> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut sorted: Vec<&TextEdit> = edits.iter().collect();
    sorted.sort_by_key(|e| e.range.start);
    // Edits whose lines touch share one changed line.
    let mut groups: Vec<(u32, u32, Vec<&TextEdit>)> = Vec::new();
    for edit in sorted {
        match groups.last_mut() {
            Some((_, last, group)) if edit.range.start.line <= *last => {
                *last = (*last).max(edit.range.end.line);
                group.push(edit);
            }
            _ => groups.push((edit.range.start.line, edit.range.end.line, vec![edit])),
        }
    }
    let mut found = Vec::new();
    for (first, last, group) in groups {
        let Some(old) = lines.get(first as usize..=(last as usize).min(lines.len() - 1)) else { continue };
        let old = old.join("\n");
        let shifted: Vec<TextEdit> = group
            .iter()
            .map(|e| {
                let mut e = (*e).clone();
                e.range.start.line -= first;
                e.range.end.line -= first;
                e
            })
            .collect();
        let mut doc = ide_text::Document::new(&old);
        if doc.apply_edits(&shifted).is_ok() {
            found.push(ChangedLine { line: first + 1, old, new: doc.text() });
        }
    }
    found
}

fn relative(root: &std::path::Path, path: &std::path::Path) -> String {
    let inside = path.strip_prefix(root).ok().map(std::path::Path::to_path_buf).or_else(|| {
        let (root, path) = (std::fs::canonicalize(root).ok()?, std::fs::canonicalize(path).ok()?);
        path.strip_prefix(root).ok().map(std::path::Path::to_path_buf)
    });
    inside.as_deref().unwrap_or(path).to_string_lossy().replace('\\', "/")
}

const SHOWN_LINES: usize = 300;
const SHOWN_CHARS: usize = 72;

/// A changed line as the preview shows it: one line, without the indent both texts share, and for a long one the text
/// around the first difference.
pub fn excerpt(old: &str, new: &str) -> (String, String) {
    let chars = |t: &str| t.replace('\n', " ").chars().collect::<Vec<char>>();
    let (old, new) = (chars(old), chars(new));
    let lead = |t: &[char]| t.iter().take_while(|c| c.is_whitespace()).count();
    let cut = lead(&old).min(lead(&new));
    let (old, new) = (&old[cut..], &new[cut..]);
    let from = if old.len().max(new.len()) > SHOWN_CHARS {
        old.iter().zip(new).take_while(|(a, b)| a == b).count().saturating_sub(24)
    } else {
        0
    };
    let window = |t: &[char]| {
        let end = (from + SHOWN_CHARS).min(t.len());
        let text: String = t.get(from..end).unwrap_or_default().iter().collect();
        format!("{}{text}{}", if from > 0 { "\u{2026}" } else { "" }, if end < t.len() { "\u{2026}" } else { "" })
    };
    (window(old), window(new))
}

/// The files of `edit` with their changed lines (at most `SHOWN_LINES`, the rest counted), paths relative to the project.
pub(crate) async fn preview_files(
    host: &ide_host::Host,
    window: &str,
    edit: &WorkspaceEdit,
) -> ide_core::IdeResult<(Vec<PreviewFile>, usize)> {
    let project = host.project(window)?;
    let edit = edit.clone();
    ide_host::ops::blocking(move || {
        let (mut files, mut room, mut more) = (Vec::new(), SHOWN_LINES, 0);
        for file in &edit.files {
            let ide_core::FileEdit::Edit { path, edits, .. } = file else { continue };
            let text = ide_workspace::file_moves::read_text(&project.documents, &path.0).unwrap_or_default();
            let shown = relative(&project.root, &path.0);
            let mut lines = changed_lines(&text, edits);
            more += lines.len().saturating_sub(room);
            lines.truncate(room);
            room -= lines.len();
            if !lines.is_empty() {
                files.push(PreviewFile { path: shown, lines });
            }
        }
        Ok((files, more))
    })
    .await
}

pub(crate) enum Next {
    Fail(String),
    Confirm(Vec<String>, String),
    Apply(ide_core::WorkspaceEdit),
}

pub(crate) fn next(refactored: ServerRefactored) -> Next {
    if let Some(text) = fatal(&refactored.problems) {
        return Next::Fail(text.to_owned());
    }
    // Kotlin's name-based caller search returns the edit only after the user confirms the warning.
    if let Some(token) = refactored.confirmation {
        let found = conflicts(&refactored.problems);
        if !found.is_empty() {
            return Next::Confirm(found, token);
        }
    }
    match refactored.edit {
        Some(edit) if !edit.files.is_empty() => Next::Apply(edit),
        _ => Next::Fail("Nothing to change".into()),
    }
}

impl DocView {
    pub(crate) fn start_signature(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return self.say(Level::Info, "Cannot perform refactoring. The file is read-only".into(), cx);
        }
        let at = self.state.read(cx).cursor();
        self.ask(
            |host, w, id, doc, pos| async move { ide_host::ops::lsp::lsp_signature_info(&host, &w, id, doc, pos).await },
            move |this, info, window, cx| {
                this.sig = Some(SignatureCard::new(info, at, window, cx));
                cx.notify();
            },
            window,
            cx,
        );
    }

    pub(crate) fn start_interface(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_extract(false, window, cx);
    }

    /// Extract Superclass of a Kotlin class: the Extract Interface card, whose members move to the superclass.
    pub(crate) fn start_superclass(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_extract(true, window, cx);
    }

    fn start_extract(&mut self, superclass: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return self.say(Level::Info, "Cannot perform refactoring. The file is read-only".into(), cx);
        }
        let at = self.state.read(cx).cursor();
        self.ask(
            move |host, w, id, doc, pos| async move {
                if superclass {
                    ide_host::ops::lsp::lsp_extract_superclass_info(&host, &w, doc, pos).await
                } else {
                    ide_host::ops::lsp::lsp_extract_interface_info(&host, &w, id, doc, pos).await
                }
            },
            move |this, info, window, cx| {
                this.iface = Some(InterfaceCard::new(info, at, superclass, window, cx));
                cx.notify();
            },
            window,
            cx,
        );
    }

    /// Moves row `i` and keeps the keyboard focus on that parameter's arrow, so the key can be pressed again.
    fn move_param(&mut self, i: usize, up: bool, keyboard: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.sig.as_mut().filter(|c| !c.busy && c.preview.is_none()) else { return };
        if !c.move_param(i, up) {
            return;
        }
        cx.notify();
        if !keyboard {
            return;
        }
        let j = if up { i - 1 } else { i + 1 };
        let row = &c.params[j];
        let (same, other, more) =
            if up { (&row.up, &row.down, j > 0) } else { (&row.down, &row.up, j + 1 < c.params.len()) };
        window.focus(if more { same } else { other }, cx);
    }

    fn card_failed(&mut self, text: String, cx: &mut Context<Self>) {
        if let Some(c) = self.sig.as_mut() {
            (c.busy, c.error) = (false, Some(text.clone()));
        }
        if let Some(c) = self.iface.as_mut() {
            (c.busy, c.error) = (false, Some(text.clone()));
        }
        if let Some(c) = self.intro.as_mut() {
            (c.busy, c.error) = (false, Some(text));
        } else if self.sig.is_none() && self.iface.is_none() {
            self.say(Level::Error, text, cx);
        }
        cx.notify();
    }

    /// Introduce Parameter (`property` false) or Introduce Property for the Kotlin expression the selection holds.
    pub(crate) fn start_introduce(&mut self, property: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return self.say(Level::Info, "Cannot perform refactoring. The file is read-only".into(), cx);
        }
        let state = self.state.read(cx);
        let selected = state.selected_range();
        if selected.is_empty() {
            let what = if property { "a property" } else { "a parameter" };
            return self.say(Level::Info, format!("Select the expression to introduce as {what}"), cx);
        }
        let range = PosRange {
            start: crate::lsp::pos_at(state.text(), selected.start),
            end: crate::lsp::pos_at(state.text(), selected.end),
        };
        self.ask(
            move |host, w, _, doc, _| async move {
                ide_host::ops::lsp::lsp_kotlin_introduce_info(&host, &w, doc, range).await
            },
            move |this, info, window, cx| {
                this.intro = Some(IntroduceCard::new(info, property, range, window, cx));
                cx.notify();
            },
            window,
            cx,
        );
    }

    pub(crate) fn introduce_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.intro.as_mut().filter(|c| !c.busy) else { return };
        if let Some(why) = card.refused().map(str::to_owned) {
            return self.card_failed(why, cx);
        }
        let name = card.name.read(cx).value().trim().to_owned();
        let kind = card.kind.read(cx).value().trim().to_owned();
        if !is_name(&name) || name.contains('$') {
            return self.card_failed("The name is not a valid identifier".into(), cx);
        }
        (card.busy, card.error) = (true, None);
        let (range, property) = (card.range, card.property);
        self.ask(
            move |host, w, _, doc, _| async move {
                Ok(ide_host::ops::lsp::lsp_kotlin_introduce(&host, &w, doc, range, property, name, kind).await)
            },
            |this, edit, window, cx| {
                if this.intro.is_none() {
                    return;
                }
                match edit {
                    Ok(edit) => this.card_apply(edit, window, cx),
                    Err(e) => this.card_failed(e.message, cx),
                }
            },
            window,
            cx,
        );
    }

    fn signature_submit(&mut self, token: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.sig.as_mut().filter(|c| !c.busy) else { return };
        let signature = match card.signature(cx) {
            Ok(s) => s,
            Err(e) => return self.card_failed(e, cx),
        };
        let Some(card) = self.sig.as_mut() else { return };
        (card.busy, card.error) = (true, None);
        let (at, delegate) = (card.at, card.delegate);
        self.ask_at(
            Some(at),
            move |host, w, id, doc, pos| async move {
                Ok(ide_host::ops::lsp::lsp_change_signature(&host, &w, id, doc, pos, signature, delegate, token).await)
            },
            |this, refactored, window, cx| this.card_next(refactored, true, window, cx),
            window,
            cx,
        );
    }

    fn interface_submit(&mut self, token: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.iface.as_mut().filter(|c| !c.busy) else { return };
        let name = card.name.read(cx).value().trim().to_owned();
        let members: Vec<String> = card
            .info
            .members
            .iter()
            .zip(&card.checked)
            .filter(|(_, on)| **on)
            .map(|(m, _)| m.handle_identifier.clone())
            .collect();
        if !is_name(&name) || members.is_empty() {
            let what = if card.superclass { "a superclass" } else { "an interface" };
            return self.card_failed(format!("Choose {what} name and at least one member"), cx);
        }
        if card.superclass {
            (card.busy, card.error) = (true, None);
            let at = card.at;
            return self.ask_at(
                Some(at),
                move |host, w, _, doc, pos| async move {
                    Ok(ide_host::ops::lsp::lsp_extract_superclass(&host, &w, doc, pos, members, name).await)
                },
                |this, refactored, window, cx| this.card_next(refactored, false, window, cx),
                window,
                cx,
            );
        }
        let Some(destination) = card.info.packages.get(card.package).cloned() else {
            return self.card_failed("No package to put the interface in".into(), cx);
        };
        (card.busy, card.error) = (true, None);
        let at = card.at;
        self.ask_at(
            Some(at),
            move |host, w, id, doc, pos| async move {
                Ok(ide_host::ops::lsp::lsp_extract_interface(
                    &host,
                    &w,
                    id,
                    doc,
                    pos,
                    members,
                    name,
                    destination,
                    token,
                )
                .await)
            },
            |this, refactored, window, cx| this.card_next(refactored, false, window, cx),
            window,
            cx,
        );
    }

    fn card_next(
        &mut self,
        refactored: ide_core::IdeResult<ServerRefactored>,
        signature: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sig.is_none() && self.iface.is_none() {
            return;
        }
        let refactored = match refactored {
            Ok(r) => r,
            Err(e) => return self.card_failed(e.message, cx),
        };
        if signature && self.sig.as_ref().is_some_and(|c| c.python) {
            return self.python_preview(refactored, window, cx);
        }
        match next(refactored) {
            Next::Fail(text) => self.card_failed(text, cx),
            Next::Apply(edit) => self.card_apply(edit, window, cx),
            Next::Confirm(found, token) => {
                let (view, back) = (cx.entity(), cx.entity());
                let prompt = Prompt {
                    title: "Problems Detected".into(),
                    body: found.join("\n"),
                    input: None,
                    choices: vec![
                        Choice::new("Continue", move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                for card in this.sig.iter_mut() {
                                    card.busy = false;
                                }
                                for card in this.iface.iter_mut() {
                                    card.busy = false;
                                }
                                if signature {
                                    this.signature_submit(Some(token), window, cx)
                                } else {
                                    this.interface_submit(Some(token), window, cx)
                                }
                            })
                        })
                        .primary(),
                        Choice::new("Cancel", move |_, _, cx| {
                            back.update(cx, |this, cx| this.card_failed("Cancelled".into(), cx))
                        }),
                    ],
                };
                self.ask_prompt(prompt, window, cx);
            }
        }
    }

    /// The Python Change Signature card: the form of name and default value rows, then the project-wide preview.
    fn python_card(&self, p: theme::Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.sig.as_ref()?;
        let title =
            div().font_weight(FontWeight::SEMIBOLD).child(format!("Change Signature of '{}'", c.info.method_name));
        let applying = c.busy && c.preview.is_some();
        let cancel = div().debug_selector(|| "sig-cancel".to_owned()).child(
            Button::new("sig-cancel")
                .small()
                .label("Cancel")
                .disabled(applying)
                .on_click(cx.listener(|this, _, window, cx| this.close_card(window, cx))),
        );
        let error = c.error.clone().map(|e| div().text_color(p.danger).child(e));
        let one_line = |text: String| {
            div().overflow_hidden().text_ellipsis().whitespace_nowrap().font_family(theme::CODE_FONT).child(text)
        };
        if let Some(v) = c.preview.as_ref() {
            let notes = (!v.notes.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Not updated, review by hand"))
                    .child(
                        div()
                            .id("py-notes")
                            .debug_selector(|| "py-notes".to_owned())
                            .flex()
                            .flex_col()
                            .gap_1()
                            .max_h(px(110.))
                            .overflow_y_scroll()
                            .text_color(p.fg_secondary)
                            .children(v.notes.iter().map(|n| div().pl_2().child(n.clone()))),
                    )
            });
            let busy = c.busy;
            return Some(
                card_shell("sig-card", &p)
                    .track_focus(&c.focus)
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        let own = this.sig.as_ref().is_some_and(|c| c.focus.is_focused(window));
                        match event.keystroke.key.as_str() {
                            "enter" if own => this.preview_apply(window, cx),
                            "escape" => this.close_card(window, cx),
                            _ => return,
                        }
                        cx.stop_propagation();
                    }))
                    .child(title)
                    .children(preview_list(v, &p))
                    .children(notes)
                    .children(error)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(
                                div().debug_selector(|| "py-apply".to_owned()).child(
                                    Button::new("py-apply")
                                        .small()
                                        .primary()
                                        .label("Refactor")
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, window, cx| this.preview_apply(window, cx))),
                                ),
                            )
                            .child(div().debug_selector(|| "py-back".to_owned()).child(
                                Button::new("py-back").small().label("Back").disabled(busy).on_click(cx.listener(
                                    |this, _, window, cx| {
                                        if let Some(c) = this.sig.as_mut() {
                                            (c.preview, c.error) = (None, None);
                                        }
                                        this.focus_signature_name(window, cx);
                                        cx.notify();
                                    },
                                )),
                            ))
                            .child(cancel),
                    )
                    .into_any_element(),
            );
        }
        let count = c.params.len();
        let rows = c.params.iter().enumerate().map(|(i, r)| {
            let up = cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.move_param(i, true, e.is_keyboard(), window, cx)
            });
            let down = cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.move_param(i, false, e.is_keyboard(), window, cx)
            });
            let annotation = r.kind.read(cx).value().trim().to_owned();
            let annotation = if annotation.len() <= 18 && !annotation.contains(char::is_whitespace) {
                annotation
            } else {
                String::new()
            };
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(div().w(px(70.)).flex_none().text_color(p.fg_secondary).overflow_hidden().child(annotation))
                .child(div().w(px(150.)).child(Input::new(&r.name)))
                .child(div().flex_1().child(Input::new(&r.default)))
                .child(row_button(("sig-up", i), format!("sig-up-{i}"), "arrow-up", "Move Up", i > 0, &r.up, up, cx))
                .child(row_button(
                    ("sig-down", i),
                    format!("sig-down-{i}"),
                    "arrow-down",
                    "Move Down",
                    i + 1 < count,
                    &r.down,
                    down,
                    cx,
                ))
                .child(div().debug_selector(move || format!("sig-remove-{i}")).child(
                    Button::new(("sig-remove", i)).small().label("\u{d7}").on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(c) = this.sig.as_mut().filter(|c| i < c.params.len()) {
                                c.params.remove(i);
                            }
                            cx.notify();
                        },
                    )),
                ))
        });
        let ready = !c.busy;
        Some(
            card_shell("sig-card", &p)
                .child(title)
                .child(Input::new(&c.name))
                .child(div().text_color(p.fg_secondary).child("Parameters: name, default value"))
                .child(div().id("sig-params").flex().flex_col().gap_1().overflow_y_scroll().children(rows))
                .child(div().debug_selector(|| "sig-add".to_owned()).child(
                    Button::new("sig-add").small().label("Add parameter").on_click(cx.listener(
                        |this, _, window, cx| {
                            if let Some(c) = this.sig.as_mut() {
                                c.params.push(ParamRow {
                                    kind: input("", window, cx),
                                    name: input("", window, cx),
                                    default: input("", window, cx),
                                    original: -1,
                                    up: cx.focus_handle(),
                                    down: cx.focus_handle(),
                                });
                            }
                            cx.notify();
                        },
                    )),
                ))
                .child(one_line(c.preview(cx)).debug_selector(|| "sig-preview".to_owned()).text_color(p.fg_secondary))
                .children(error)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(
                            div().debug_selector(|| "sig-ok".to_owned()).child(
                                Button::new("sig-ok").small().primary().label("Preview").disabled(!ready).on_click(
                                    cx.listener(|this, _, window, cx| this.signature_submit(None, window, cx)),
                                ),
                            ),
                        )
                        .child(cancel),
                )
                .into_any_element(),
        )
    }

    /// The Go Change Signature card: its parameters move and go, nothing else can change.
    fn go_card(&self, p: theme::Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.sig.as_ref()?;
        let count = c.params.len();
        let rows = c.params.iter().enumerate().filter_map(|(i, r)| {
            let original = c.info.parameters.get(usize::try_from(r.original).ok()?)?;
            let up = cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.move_param(i, true, e.is_keyboard(), window, cx)
            });
            let down = cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.move_param(i, false, e.is_keyboard(), window, cx)
            });
            let remove = cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(c) = this.sig.as_mut().filter(|c| i < c.params.len()) {
                    c.params.remove(i);
                }
                cx.notify();
            });
            Some(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme::CODE_FONT)
                            .child(format!("{} {}", original.name, original.type_name)),
                    )
                    .child(row_button(
                        ("sig-up", i),
                        format!("sig-up-{i}"),
                        "arrow-up",
                        "Move Up",
                        i > 0,
                        &r.up,
                        up,
                        cx,
                    ))
                    .child(row_button(
                        ("sig-down", i),
                        format!("sig-down-{i}"),
                        "arrow-down",
                        "Move Down",
                        i + 1 < count,
                        &r.down,
                        down,
                        cx,
                    ))
                    .child(div().debug_selector(move || format!("sig-remove-{i}")).child(
                        Button::new(("sig-remove", i)).small().tooltip("Remove").label("\u{d7}").on_click(remove),
                    )),
            )
        });
        Some(
            card_shell("sig-card", &p)
                .track_focus(&c.focus)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    let own = this.sig.as_ref().is_some_and(|c| c.focus.is_focused(window));
                    if own && event.keystroke.key == "enter" {
                        this.signature_submit(None, window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Change Signature of '{}'", c.info.method_name)),
                )
                .child(div().id("sig-params").flex().flex_col().gap_1().overflow_y_scroll().children(rows))
                .child(
                    div()
                        .debug_selector(|| "sig-preview".to_owned())
                        .text_color(p.fg_secondary)
                        .font_family(theme::CODE_FONT)
                        .truncate()
                        .child(c.preview(cx)),
                )
                .child(
                    div()
                        .text_color(p.fg_secondary)
                        .child(crate::locale::text("Go supports reordering and removing parameters only")),
                )
                .children(c.error.clone().map(|e| div().text_color(p.danger).child(e)))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(
                            div().debug_selector(|| "sig-ok".to_owned()).child(
                                Button::new("sig-ok").small().primary().label("Refactor").disabled(c.busy).on_click(
                                    cx.listener(|this, _, window, cx| this.signature_submit(None, window, cx)),
                                ),
                            ),
                        )
                        .child(
                            div().debug_selector(|| "sig-cancel".to_owned()).child(
                                Button::new("sig-cancel")
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| this.close_card(window, cx))),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn card_apply(&mut self, edit: ide_core::WorkspaceEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.ask(
            move |host, w, _, _, _| async move { Ok(ide_host::ops::lsp::apply_workspace_edit(&host, &w, edit).await) },
            |this, applied, window, cx| match applied {
                Ok(()) => {
                    (this.sig, this.iface, this.intro) = (None, None, None);
                    this.state.update(cx, |s, cx| s.focus(window, cx));
                    cx.notify();
                }
                Err(e) => {
                    if let Some(card) = this.sig.as_mut() {
                        card.preview = None;
                    }
                    this.focus_signature_name(window, cx);
                    this.card_failed(e.message, cx)
                }
            },
            window,
            cx,
        );
    }

    /// The host's answer to Preview or Refactor of the signature card, from its request.
    pub fn signature_answer(
        &mut self,
        refactored: ide_core::IdeResult<ServerRefactored>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.card_next(refactored, true, window, cx)
    }

    /// Shows what a Python Change Signature would do, from the host's answer: its problems are not asked about first,
    /// the preview is where they are reviewed.
    fn python_preview(&mut self, refactored: ServerRefactored, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = fatal(&refactored.problems) {
            return self.card_failed(text.to_owned(), cx);
        }
        let notes = conflicts(&refactored.problems);
        let Some(edit) = refactored.edit.filter(|e| !e.files.is_empty()) else {
            return self.card_failed("Nothing to change".into(), cx);
        };
        let shown = edit.clone();
        self.ask(
            move |host, w, _, _, _| async move { Ok(preview_files(&host, &w, &shown).await) },
            move |this, listed, window, cx| match listed {
                Ok((files, more)) => {
                    if let Some(card) = this.sig.as_mut() {
                        (card.busy, card.error) = (false, None);
                        card.preview = Some(Preview { edit, files, notes, more });
                        window.focus(&card.focus, cx);
                    }
                    cx.notify();
                }
                Err(e) => this.card_failed(e.message, cx),
            },
            window,
            cx,
        );
    }

    /// The name field of the signature card has the keyboard, so Enter cannot reach the source file.
    fn focus_signature_name(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = self.sig.as_ref() {
            let handle = if card.go { card.focus.clone() } else { card.name.read(cx).focus_handle(cx) };
            window.focus(&handle, cx);
        }
    }

    pub(crate) fn has_card(&self) -> bool {
        self.hier.is_some() || self.sig.is_some() || self.iface.is_some() || self.intro.is_some()
    }

    /// Closes the open card, cancelling what it asked the host, and gives the keyboard back to the editor.
    pub(crate) fn close_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_card() || self.sig.as_ref().is_some_and(|c| c.busy && c.preview.is_some()) {
            return;
        }
        (self.hier, self.sig, self.iface, self.intro) = (None, None, None, None);
        if let Some(provider) = &self.provider {
            provider.cancel_action();
        }
        self.state.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// Refactor of the preview: applies the edit the host computed.
    fn preview_apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.sig.as_mut().filter(|c| !c.busy) else { return };
        let Some(edit) = card.preview.as_ref().map(|p| p.edit.clone()) else { return };
        (card.busy, card.error) = (true, None);
        self.card_apply(edit, window, cx);
    }

    /// The card, whose fields take Enter for its default button.
    pub(crate) fn java_card_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let card = self.card_view(cx)?;
        Some(
            div()
                .absolute()
                .inset_0()
                .capture_action(cx.listener(|this, _: &gpui_kit::base::input::Enter, window, cx| {
                    cx.stop_propagation();
                    if this.sig.is_some() {
                        this.signature_submit(None, window, cx)
                    } else if this.intro.is_some() {
                        this.introduce_submit(window, cx)
                    } else {
                        this.interface_submit(None, window, cx)
                    }
                }))
                .child(card)
                .into_any_element(),
        )
    }

    fn card_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let shell = |id: &'static str| card_shell(id, &p);
        let buttons = |ok: &'static str, cancel: &'static str, ready: bool, cx: &mut Context<Self>| {
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(div().debug_selector(move || ok.to_owned()).child(
                    Button::new(ok).small().primary().label("Refactor").disabled(!ready).on_click(cx.listener(
                        move |this, _, window, cx| match ok {
                            "sig-ok" => this.signature_submit(None, window, cx),
                            "intro-ok" => this.introduce_submit(window, cx),
                            _ => this.interface_submit(None, window, cx),
                        },
                    )),
                ))
                .child(
                    div().debug_selector(move || cancel.to_owned()).child(
                        Button::new(cancel)
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| this.close_card(window, cx))),
                    ),
                )
        };
        if let Some(c) = self.intro.as_ref() {
            let title = if c.property { "Introduce Property" } else { "Introduce Parameter" };
            let ready = !c.busy && c.refused().is_none();
            let target = if c.property {
                "a private property of the class".to_owned()
            } else {
                format!("a parameter of {} with the expression as its default value", c.info.function_name)
            };
            return Some(
                shell("intro-card")
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(
                        div()
                            .text_color(p.fg_secondary)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(format!("{} becomes {target}", c.info.expression)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&c.name)))
                            .child(div().w(px(150.)).child(Input::new(&c.kind))),
                    )
                    .child(div().text_color(p.fg_secondary).child(if c.property {
                        "Name and type; leave the type empty to infer it"
                    } else {
                        // Kotlin infers no parameter's type.
                        "Name and type"
                    }))
                    .children(
                        c.refused().or(c.error.as_deref()).map(|e| div().text_color(p.danger).child(e.to_owned())),
                    )
                    .child(buttons("intro-ok", "intro-cancel", ready, cx))
                    .into_any_element(),
            );
        }
        if self.sig.as_ref().is_some_and(|c| c.python) {
            return self.python_card(p, cx);
        }
        if self.sig.as_ref().is_some_and(|c| c.go) {
            return self.go_card(p, cx);
        }
        if let Some(c) = self.sig.as_ref() {
            let count = c.params.len();
            let rows = c.params.iter().enumerate().map(|(i, r)| {
                let up = cx.listener(move |this, e: &ClickEvent, window, cx| {
                    this.move_param(i, true, e.is_keyboard(), window, cx)
                });
                let down = cx.listener(move |this, e: &ClickEvent, window, cx| {
                    this.move_param(i, false, e.is_keyboard(), window, cx)
                });
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(div().w(px(130.)).child(Input::new(&r.kind)))
                    .child(div().w(px(130.)).child(Input::new(&r.name)))
                    .child(div().w(px(110.)).child(Input::new(&r.default)))
                    .child(row_button(
                        ("sig-up", i),
                        format!("sig-up-{i}"),
                        "arrow-up",
                        "Move Up",
                        i > 0,
                        &r.up,
                        up,
                        cx,
                    ))
                    .child(row_button(
                        ("sig-down", i),
                        format!("sig-down-{i}"),
                        "arrow-down",
                        "Move Down",
                        i + 1 < count,
                        &r.down,
                        down,
                        cx,
                    ))
                    .child(div().debug_selector(move || format!("sig-remove-{i}")).child(
                        Button::new(("sig-remove", i)).small().label("\u{d7}").on_click(cx.listener(
                            move |this, _, _, cx| {
                                if let Some(c) = this.sig.as_mut().filter(|c| i < c.params.len()) {
                                    c.params.remove(i);
                                }
                                cx.notify();
                            },
                        )),
                    ))
            });
            let ready = !c.busy;
            return Some(
                shell("sig-card")
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Change Signature of '{}'", c.info.method_name)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(div().w(px(150.)).child(Input::new(&c.returns)))
                            .child(div().flex_1().child(Input::new(&c.name))),
                    )
                    .child(div().text_color(p.fg_secondary).child(if c.kotlin {
                        "Parameters: type, name, default value"
                    } else {
                        "Parameters: type, name, default value for a new one"
                    }))
                    .child(div().id("sig-params").flex().flex_col().gap_1().overflow_y_scroll().children(rows))
                    .child(div().debug_selector(|| "sig-add".to_owned()).child(
                        Button::new("sig-add").small().label("Add parameter").on_click(cx.listener(
                            |this, _, window, cx| {
                                if let Some(c) = this.sig.as_mut() {
                                    c.params.push(ParamRow {
                                        kind: input("", window, cx),
                                        name: input("", window, cx),
                                        default: input("", window, cx),
                                        original: -1,
                                        up: cx.focus_handle(),
                                        down: cx.focus_handle(),
                                    });
                                }
                                cx.notify();
                            },
                        )),
                    ))
                    .child(
                        div()
                            .debug_selector(|| "sig-preview".to_owned())
                            .text_color(p.fg_secondary)
                            .font_family(theme::CODE_FONT)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(c.preview(cx)),
                    )
                    .when(!c.kotlin, |card| {
                        card.child(
                            div()
                                .debug_selector(|| "sig-delegate".to_owned())
                                .child(
                                    Checkbox::new("sig-delegate-box")
                                        .label("Delegate via overloading method")
                                        .checked(c.delegate),
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        if let Some(c) = this.sig.as_mut() {
                                            c.delegate = !c.delegate;
                                        }
                                        cx.notify();
                                    }),
                                )
                                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                    if event.keystroke.key == "enter" {
                                        cx.stop_propagation();
                                        this.signature_submit(None, window, cx)
                                    } else if event.keystroke.key == "space"
                                        && let Some(c) = this.sig.as_mut()
                                    {
                                        c.delegate = !c.delegate;
                                        cx.stop_propagation();
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .children(c.error.clone().map(|e| div().text_color(p.danger).child(e)))
                    .child(buttons("sig-ok", "sig-cancel", ready, cx))
                    .into_any_element(),
            );
        }
        let c = self.iface.as_ref()?;
        let members = c.info.members.iter().enumerate().map(|(i, m)| {
            let label = match &m.parameters {
                Some(ps) => format!("{} {}({})", m.type_name, m.name, ps.join(", ")),
                None if m.type_name.is_empty() => m.name.clone(),
                None => format!("{} {}", m.type_name, m.name),
            };
            div()
                .id(("iface-member", i))
                .debug_selector(move || format!("iface-member-{i}"))
                .h(px(24.))
                .child(Checkbox::new(("iface-member-box", i)).label(label).checked(c.checked[i]))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(c) = this.iface.as_mut() {
                            c.checked[i] = !c.checked[i];
                        }
                        cx.notify();
                    }),
                )
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "enter" {
                        cx.stop_propagation();
                        this.interface_submit(None, window, cx)
                    } else if event.keystroke.key == "space"
                        && let Some(c) = this.iface.as_mut()
                    {
                        c.checked[i] = !c.checked[i];
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
        });
        let packages = c.info.packages.iter().enumerate().map(|(i, pkg)| {
            let name = package_label(pkg);
            div()
                .id(("iface-package", i))
                .debug_selector(move || format!("iface-package-{i}"))
                .h(px(24.))
                .flex_none()
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .when(c.package == i, |r| r.bg(p.selected))
                .child(name)
                .children(package_folder(&c.info.packages, i).map(|f| div().text_color(p.fg_secondary).child(f)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(c) = this.iface.as_mut() {
                            c.package = i;
                        }
                        cx.notify();
                    }),
                )
        });
        let ready = !c.busy && c.checked.iter().any(|b| *b);
        let (title, members_label) = if c.superclass {
            ("Extract Superclass", "Members to move to the superclass:")
        } else {
            ("Extract Interface", "Members to declare in the interface:")
        };
        Some(
            shell("iface-card")
                .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{title} from '{}'", c.info.class_name)))
                .child(Input::new(&c.name))
                .when(!c.superclass, |d| {
                    d.child(div().text_color(p.fg_secondary).child("Package:")).child(
                        div()
                            .id("iface-packages")
                            .flex()
                            .flex_col()
                            .max_h(px(90.))
                            .overflow_y_scroll()
                            .track_scroll(&c.scroll)
                            .children(packages),
                    )
                })
                .child(div().text_color(p.fg_secondary).child(members_label))
                .child(div().id("iface-members").flex().flex_col().overflow_y_scroll().children(members))
                .children(c.error.clone().map(|e| div().text_color(p.danger).child(e)))
                .child(buttons("iface-ok", "iface-cancel", ready, cx))
                .into_any_element(),
        )
    }
}

/// How much a preview changes, and every changed line under its file.
pub(crate) fn preview_list(v: &Preview, p: &theme::Palette) -> [AnyElement; 2] {
    let p = *p;
    let one_line = |text: String| {
        div().overflow_hidden().text_ellipsis().whitespace_nowrap().font_family(theme::CODE_FONT).child(text)
    };
    let changes: usize = v.files.iter().map(|f| f.lines.len()).sum();
    let files = v.files.iter().enumerate().map(|(i, f)| {
        div()
            .debug_selector(move || format!("py-file-{i}"))
            .flex()
            .flex_col()
            .gap_1()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(f.path.clone()))
            .children(f.lines.iter().enumerate().map(|(j, l)| {
                let (old, new) = excerpt(&l.old, &l.new);
                let tip = format!("{}\n->\n{}", l.old.trim(), l.new.trim());
                div()
                    .id(("py-line", i * 100_000 + j))
                    .tooltip(theme::tooltip(tip))
                    .flex()
                    .flex_row()
                    .gap_2()
                    .pl_2()
                    .child(div().w(px(36.)).flex_none().text_color(p.fg_secondary).child(l.line.to_string()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(one_line(old).text_color(p.fg_secondary))
                            .child(one_line(format!("-> {new}"))),
                    )
            }))
    });
    let summary = div().text_color(p.fg_secondary).child(format!(
        "{changes} {} in {} {}",
        if changes == 1 { "change" } else { "changes" },
        v.files.len(),
        if v.files.len() == 1 { "file" } else { "files" }
    ));
    let list = div()
        .id("py-preview")
        .debug_selector(|| "py-preview".to_owned())
        .flex()
        .flex_col()
        .gap_2()
        .max_h(px(240.))
        .overflow_y_scroll()
        .children(files)
        .when(v.more > 0, |d| d.child(div().text_color(p.fg_secondary).child(format!("and {} more", v.more))));
    [summary.into_any_element(), list.into_any_element()]
}

pub(crate) fn card_shell(id: &'static str, p: &theme::Palette) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .occlude()
        .absolute()
        .top(metrics::titlebar())
        .left_0()
        .right_0()
        .mx_auto()
        .w(px(560.))
        .max_w_full()
        .max_h(px(480.))
        .p_3()
        .flex()
        .flex_col()
        .gap_2()
        .rounded(metrics::control_radius())
        .border_1()
        .border_color(p.border)
        .bg(p.island)
        .text_size(metrics::fs_ui())
        .shadow_md()
}

/// A small icon button of a card row, with its tooltip: a tab stop with a focus ring that Enter and Space press;
/// dimmed and inert when `enabled` is false.
#[allow(clippy::too_many_arguments)]
fn row_button(
    id: (&'static str, usize),
    selector: String,
    icon: &'static str,
    tip: &'static str,
    enabled: bool,
    focus: &FocusHandle,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    div().debug_selector(move || selector.clone()).flex_none().child(
        Button::new(id)
            .ghost()
            .small()
            .disabled(!enabled)
            .tooltip(tip)
            .accessibility_label(tip)
            .track_focus(focus)
            .child(crate::icons::icon(icon, metrics::ICON, cx))
            .on_click(on_click),
    )
}

#[cfg(test)]
mod tests {
    use super::{Next, changed_lines, excerpt, next, own_package, package_folder, package_label};
    use ide_core::{Pos, Range, TextEdit};
    use ide_lsp::types::{ProblemSeverity, RefactoringProblem, ServerRefactored};

    fn edit(line: u32, from: u32, to: u32, text: &str) -> TextEdit {
        TextEdit { range: Range { start: Pos::new(line, from), end: Pos::new(line, to) }, new_text: text.into() }
    }

    #[test]
    fn changed_lines_show_each_touched_line_before_and_after() {
        let found = changed_lines("f(1, 2)\nx = 0\nf(3, 4)\n", &[edit(2, 2, 6, "4, 3"), edit(0, 2, 6, "2, 1")]);
        let found: Vec<_> = found.iter().map(|l| (l.line, l.old.as_str(), l.new.as_str())).collect();
        assert_eq!(found, [(1, "f(1, 2)", "f(2, 1)"), (3, "f(3, 4)", "f(4, 3)")]);
    }

    #[test]
    fn edits_on_touching_lines_are_one_changed_line_and_never_list_a_line_twice() {
        let two_lines = TextEdit { range: Range { start: Pos::new(0, 1), end: Pos::new(1, 1) }, new_text: "x".into() };
        let found = changed_lines("abc\ndef\nghi\n", &[edit(1, 2, 3, "Z"), two_lines]);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].line, found[0].old.as_str()), (1, "abc\ndef"));
    }

    #[test]
    fn a_long_line_is_shown_around_its_first_difference() {
        let (old, new) = excerpt("        f(1, 2)", "        f(2, 1)");
        assert_eq!((old.as_str(), new.as_str()), ("f(1, 2)", "f(2, 1)"));
        let long = |tail: &str| format!("    call({}{tail})", "argument, ".repeat(30));
        let (old, new) = excerpt(&long("old"), &long("new"));
        assert!(old.starts_with('\u{2026}') && new.starts_with('\u{2026}'), "{old}");
        assert!(old.chars().count() <= 74);
        assert_ne!(old, new, "the difference is in view");
    }

    #[test]
    fn two_edits_on_one_line_are_one_changed_line() {
        let found = changed_lines("f(a, b)\n", &[edit(0, 2, 3, "b"), edit(0, 5, 6, "a")]);
        assert_eq!((found.len(), found[0].new.as_str()), (1, "f(b, a)"));
    }

    #[test]
    fn the_package_of_the_class_is_chosen_and_equal_names_show_their_folder() {
        let pkg = |name: &str, root: &str, own: bool| {
            serde_json::json!({ "displayName": name, "path": format!("/app/{root}"), "isParentOfSelectedFile": own })
                .to_string()
        };
        let packages = [pkg("a", "main", false), pkg("a.b", "main", true), pkg("a.b", "test", false)];
        assert_eq!(own_package(&packages), 1);
        assert_eq!(package_folder(&packages, 0), None);
        assert_eq!(package_folder(&packages, 2).as_deref(), Some("/app/test"));
        assert_eq!(own_package(&["{\"name\":\"shop\"}".to_owned()]), 0);
    }

    #[test]
    fn interface_shows_the_destination_label_without_its_uri() {
        let destination = r#"{"displayName":"demo","name":"fallback","uri":"file:///project/src/demo"}"#;
        assert_eq!(package_label(destination), "demo");
        assert_eq!(package_label(r#"{"displayName":"(default package)"}"#), "(default package)");
        assert_eq!(package_label(r#"{"name":"legacy"}"#), "legacy");
        assert_eq!(package_label(r#"{"displayName":"","name":"demo"}"#), "demo");
        assert_eq!(package_label(r#""as.string""#), "as.string");
        assert_eq!(package_label("plain.package"), "plain.package");
        assert_eq!(package_label(""), "(default package)");
        assert_eq!(package_label(r#"{"name":"","kotlin":true}"#), "(default package)");
    }

    #[test]
    fn kotlin_signature_warns_before_the_host_returns_an_edit() {
        let mut reply = ServerRefactored {
            problems: vec![RefactoringProblem {
                severity: ProblemSeverity::Warning,
                message: "Calls were found by name".into(),
            }],
            confirmation: Some("by-name".into()),
            edit: None,
        };
        let Next::Confirm(messages, token) = next(reply.clone()) else {
            panic!("the warning needs an explicit decision before applying changes");
        };
        assert_eq!(messages, ["Calls were found by name"]);
        assert_eq!(token, "by-name");

        reply
            .problems
            .push(RefactoringProblem { severity: ProblemSeverity::Fatal, message: "Invalid signature".into() });
        assert!(matches!(next(reply.clone()), Next::Fail(message) if message == "Invalid signature"));

        reply.problems.clear();
        reply.confirmation = None;
        assert!(matches!(next(reply), Next::Fail(message) if message == "Nothing to change"));
    }
}
