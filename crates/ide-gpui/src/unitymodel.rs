//! The Unity Project tab: editor version, installed packages, assembly definitions with their references, and what is
//! wrong with them.

use crate::backend::Backend;
use crate::dotnetdiag::{button, failure, header};
use crate::locale::{message, messages, text};
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::RequestId;
use ide_host::ops;
use ide_workspace::unity::model::{UnityAssemblyReference, UnityDiagnostic, UnityPackageSource, UnityProjectModel};

actions!(unity, [ShowUnityProjectModel]);

const DASH: &str = "\u{2014}";

pub fn diagnostic_text(d: &UnityDiagnostic) -> String {
    match d {
        UnityDiagnostic::MissingMeta { path } => message("Missing .meta file: {path}", "path", path),
        UnityDiagnostic::InvalidMeta { path, message } => {
            messages("Invalid .meta file {path}: {message}", &[("path", path), ("message", &text(message))])
        }
        UnityDiagnostic::InvalidDefinition { path, message } => {
            messages("Invalid assembly definition {path}: {message}", &[("path", path), ("message", &text(message))])
        }
        UnityDiagnostic::UnresolvedReference { path, reference } => {
            messages("Unresolved reference \"{reference}\" in {path}", &[("reference", reference), ("path", path)])
        }
        UnityDiagnostic::DuplicateAssemblyName { name, paths } => {
            messages("Duplicate assembly name \"{name}\": {paths}", &[("name", name), ("paths", &paths.join(", "))])
        }
    }
}

/// What a reference points at, with the GUID of its `.meta`.
fn reference_target(r: &UnityAssemblyReference) -> String {
    if !r.resolved {
        return text("Unresolved").to_string();
    }
    let guid = r.guid.as_ref().map(|g| format!("GUID:{g}"));
    let parts: Vec<String> = [r.assembly.clone(), r.path.clone(), guid].into_iter().flatten().collect();
    if parts.is_empty() { text("Resolved").to_string() } else { parts.join(" \u{b7} ") }
}

fn platforms(include: &[String], exclude: &[String]) -> String {
    let list =
        |label: &str, names: &[String]| (!names.is_empty()).then(|| message(label, "platforms", &names.join(", ")));
    let parts = [list("Include: {platforms}", include), list("Exclude: {platforms}", exclude)];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    if parts.is_empty() { text("All platforms").to_string() } else { parts.join("; ") }
}

pub struct ModelView {
    backend: Backend,
    pub model: Option<UnityProjectModel>,
    pub error: Option<String>,
    /// The scan that runs.
    request: Option<RequestId>,
    focus: FocusHandle,
}

impl ModelView {
    fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        let mut this = Self { backend, model: None, error: None, request: None, focus: cx.focus_handle() };
        this.load(cx);
        this
    }

    fn cancel(&mut self) {
        if let Some(request) = self.request.take() {
            self.backend.host.cancel_request(request);
        }
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        self.cancel();
        let request = RequestId::next();
        self.request = Some(request);
        let task = self
            .backend
            .call(cx, move |host, w| async move { ops::unity::unity_project_model(&host, &w, request).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.request != Some(request) {
                    return;
                }
                this.request = None;
                (this.model, this.error) = match result {
                    Ok(model) => (Some(model), None),
                    Err(e) => (None, Some(text(&e.message).to_string())),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

impl Drop for ModelView {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Focusable for ModelView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn section(title: String, p: &theme::Palette) -> Div {
    let title = div().font_weight(FontWeight::SEMIBOLD).text_color(p.fg).child(title);
    div().flex().flex_col().gap(px(4.)).child(title)
}

fn field(label: &str, value: impl Into<SharedString>, p: &theme::Palette) -> Div {
    div()
        .flex()
        .flex_row()
        .gap(px(8.))
        .child(div().w(px(130.)).flex_none().text_color(p.fg_muted).child(text(label)))
        .child(div().flex_1().min_w_0().child(value.into()))
}

fn card(title: &str, p: &theme::Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .p(px(8.))
        .rounded(metrics::control_radius())
        .border_1()
        .border_color(p.border)
        .child(div().font_weight(FontWeight::MEDIUM).child(title.to_owned()))
}

fn none(why: &str, p: &theme::Palette) -> Div {
    div().text_color(p.fg_muted).child(text(why))
}

fn target(r: &UnityAssemblyReference, p: &theme::Palette) -> Div {
    let color = if r.resolved { p.fg_muted } else { p.warning };
    div().flex_1().min_w_0().text_color(color).child(format!("\u{2192} {}", reference_target(r)))
}

fn content(m: &UnityProjectModel, p: &theme::Palette) -> Div {
    let counted = |label: &str, n: usize| format!("{} ({n})", text(label));
    let from = match m.package_source {
        Some(UnityPackageSource::Lockfile) => "Packages/packages-lock.json".into(),
        Some(UnityPackageSource::Manifest) => "Packages/manifest.json".into(),
        None => text("None"),
    };
    let version = m.editor_version.clone().map_or_else(|| text("Unknown"), SharedString::from);
    let project = section(text("Project").to_string(), p).child(field("Editor version", version, p)).child(field(
        "Packages from",
        from,
        p,
    ));

    // What is wrong comes before the long lists.
    let diagnostics = section(counted("Diagnostics", m.diagnostics.len()), p)
        .when(m.diagnostics.is_empty(), |d| d.child(none("No diagnostics.", p)))
        .children(m.diagnostics.iter().map(|d| div().text_color(p.warning).child(diagnostic_text(d))));

    let packages = section(counted("Packages", m.packages.len()), p)
        .when(m.packages.is_empty(), |d| d.child(none("No installed packages were resolved.", p)))
        .children(m.packages.iter().map(|k| {
            let source = k.source.as_ref().map(|s| format!("{} {s}", text("Source")));
            let depth = k.depth.map(|d| format!("{} {d}", text("Depth")));
            let info: Vec<String> = [source, depth].into_iter().flatten().collect();
            div()
                .flex()
                .flex_row()
                .gap(px(8.))
                .child(div().min_w_0().truncate().child(k.name.clone()))
                .child(div().flex_none().child(k.version.clone()))
                .child(div().flex_none().text_color(p.fg_muted).child(info.join(" \u{b7} ")))
        }));

    let assemblies = section(counted("Assembly definitions", m.assemblies.len()), p)
        .when(m.assemblies.is_empty(), |d| d.child(none("No .asmdef files were found.", p)))
        .children(m.assemblies.iter().map(|a| {
            let or_dash = |v: &Option<String>| v.clone().unwrap_or_else(|| DASH.into());
            card(&a.name, p)
                .child(field("Path", a.path.clone(), p))
                .child(field("Root namespace", or_dash(&a.root_namespace), p))
                .child(field("GUID", or_dash(&a.guid), p))
                .child(field("Platforms", platforms(&a.include_platforms, &a.exclude_platforms), p))
                .child(field("Auto referenced", text(if a.auto_referenced { "Yes" } else { "No" }), p))
                .when(a.references.is_empty(), |d| d.child(none("No references.", p)))
                .children(a.references.iter().map(|r| {
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(div().min_w_0().child(r.reference.clone()))
                        .child(target(r, p))
                }))
        }));

    let asmrefs = section(text(".asmref files").to_string(), p)
        .when(m.asmrefs.is_empty(), |d| d.child(none("No .asmref files were found.", p)))
        .children(m.asmrefs.iter().map(|f| {
            card(&f.path, p)
                .child(field("GUID", f.guid.clone().unwrap_or_else(|| DASH.into()), p))
                .child(field("Reference", f.reference.reference.clone(), p))
                .child(target(&f.reference, p))
        }));

    div().flex().flex_col().gap(px(16.)).p(px(12.)).children([project, diagnostics, packages, assemblies, asmrefs])
}

impl Render for ModelView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let json = self.model.clone();
        let top = header(&p)
            .child(
                button("unity-model-refresh", "refresh", "Refresh Unity Project Model", true, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
            )
            .child(button("unity-model-copy", "copy", "Copy as JSON", json.is_some(), cx).when_some(
                json,
                |d, model| {
                    d.on_click(move |_, _, cx| {
                        let text = serde_json::to_string_pretty(&model).unwrap_or_default();
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    })
                },
            ))
            .when(self.request.is_some(), |d| {
                d.child(div().text_color(p.fg_muted).child(text("Reading Unity project\u{2026}")))
            });
        div()
            .id("unity-model")
            .debug_selector(|| "unity-model".into())
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(top)
            .children(self.error.as_ref().map(|why| failure(why, cx)))
            .children(
                self.model.as_ref().map(|m| {
                    div().id("unity-model-content").flex_1().min_h_0().overflow_y_scroll().child(content(m, &p))
                }),
            )
    }
}

/// Opens the tab, or reads the project again when it is open.
pub fn show(w: &mut Workspace, cx: &mut Context<Workspace>) -> Entity<ModelView> {
    let backend = w.backend().clone();
    let view = cx.new(|cx| ModelView::new(backend, cx));
    let tab = crate::editor::ViewTab {
        key: "unity-project".into(),
        title: text("Unity Project"),
        icon: "unity-connected",
        view: view.clone().into(),
    };
    w.editors().update(cx, |a, cx| a.open_view(tab, cx));
    view
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_workspace::unity::model::UnityReferenceKind;

    #[test]
    fn references_and_platforms_read_as_written() {
        let mut r = UnityAssemblyReference {
            reference: "UI".into(),
            kind: UnityReferenceKind::Name,
            resolved: true,
            path: Some("Assets/UI/UI.asmdef".into()),
            assembly: Some("UI".into()),
            guid: Some("22".into()),
        };
        assert_eq!(reference_target(&r), "UI \u{b7} Assets/UI/UI.asmdef \u{b7} GUID:22");
        r.resolved = false;
        assert_eq!(reference_target(&r), "Unresolved");
        assert_eq!(platforms(&[], &[]), "All platforms");
        assert_eq!(platforms(&["Editor".into()], &["iOS".into()]), "Include: Editor; Exclude: iOS");
    }
}
