//! View › Show Bytecode (IDEA's Show Kotlin Bytecode): the `javap` listing of the classes the file in front compiled
//! to, in an editor tab, at the method around the caret. The project is built first when the classes are missing or
//! older than the file. Decompile shows the same classes as Java (jdtls's decompiler); Show Bytecode goes back.

use crate::backend::Backend;
use crate::prompt::Level;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::input::{Editor, EditorState, Position};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_build::bytecode;
use ide_core::{IdeError, IdeResult, SymbolKind};
use ide_host::ops;
use std::path::{Path, PathBuf};

actions!(bytecode, [ShowBytecode]);

/// Source files whose compiler writes class files.
const JVM_SOURCES: [&str; 4] = ["kt", "java", "groovy", "scala"];

/// What runs once the build Show Bytecode started ends.
type AfterBuild = Box<dyn FnOnce(bool, &mut Context<crate::build::BuildPanel>)>;

/// The classes of `source` and their listing.
pub struct Listing {
    pub classes: Vec<PathBuf>,
    pub text: String,
}

/// Finds the classes `source` compiled to; none, or older than the source, is an error that says so.
fn find(root: &Path, source: &Path, text: &str) -> IdeResult<Vec<PathBuf>> {
    let outputs = bytecode::output_dirs_of(&bytecode::module_of(source, root), source);
    let classes = bytecode::classes_of(source, text, &outputs);
    if classes.is_empty() {
        return Err(IdeError::not_found("No class files"));
    }
    if bytecode::outdated(source, &classes) {
        return Err(IdeError::not_found("The class files are older than the source"));
    }
    Ok(classes)
}

async fn listing(host: &ide_host::Host, w: &str, source: PathBuf, text: String) -> IdeResult<Listing> {
    let project = host.project(w)?;
    let root = project.root.clone();
    let settings = project.settings.effective();
    host.blocking(move || {
        let classes = find(&root, &source, &text)?;
        let jdk = ide_sdk::apply::module_jdk(&root, &bytecode::module_of(&source, &root), &settings);
        let text = bytecode::disassemble(jdk.as_ref().map(|j| j.home.as_path()), &classes)?;
        Ok(Listing { classes, text })
    })
    .await
}

/// The row of `method`'s listing in `text` (`  public final int total(int);`), if it has one.
pub fn method_row(text: &str, method: &str) -> Option<usize> {
    let needle = format!("{method}(");
    text.lines().position(|l| {
        let l = l.trim_start();
        !l.starts_with("//")
            && l.ends_with(';')
            && l.split_whitespace().any(|w| w.starts_with(&needle) || w.contains(&format!(".{needle}")))
    })
}

/// A method's name as servers list it (jdtls: `pages()`, `<T> of(T)`), without its signature or type parameters.
pub fn bare_name(name: &str) -> String {
    let name = name.split('(').next().unwrap_or(name).trim();
    name.rsplit(' ').next().unwrap_or(name).to_owned()
}

/// The innermost function or method around `row` in `view`'s outline.
fn method_at(view: &crate::editor::DocView, row: u32) -> Option<String> {
    let outline = &view.decor.outline;
    outline.chain(row).into_iter().rev().map(|i| outline.node(i)).find_map(|n| {
        matches!(n.kind, SymbolKind::Method | SymbolKind::Function | SymbolKind::Constructor)
            .then(|| bare_name(&n.name))
    })
}

/// Show Bytecode on the editor in front.
pub fn show(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(view) = ws.active_editor(cx) else { return };
    let (source, text, method) = view.read_with(cx, |v, cx| {
        let row = v.cursor(cx).line;
        (v.path.clone(), v.text(cx), method_at(v, row))
    });
    if !source.extension().and_then(|e| e.to_str()).is_some_and(|e| JVM_SOURCES.contains(&e)) {
        return ws.notify(Level::Info, "Show Bytecode works on Kotlin, Java, Groovy and Scala files.", cx);
    }
    if ws.editors().read(cx).to_save(cx).is_empty() {
        return show_for(ws, source, text, method, true, window, cx);
    }
    // The class files are compared with the file on disk: unsaved edits are saved first, as a build does.
    let weak = cx.entity().downgrade();
    ws.editors().update(cx, |a, cx| {
        a.save_all_then(
            move |window, cx| {
                weak.update(cx, |w, cx| show_for(w, source, text, method, true, window, cx)).ok();
            },
            cx,
        )
    });
}

fn show_for(
    ws: &mut Workspace,
    source: PathBuf,
    text: String,
    method: Option<String>,
    build_first: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let backend = ws.backend().clone();
    let (s, t) = (source.clone(), text.clone());
    let task = backend.call_trusted(cx, move |host, w| async move { listing(&host, &w, s, t).await });
    cx.spawn_in(window, async move |ws, cx| {
        let result = task.await;
        ws.update_in(cx, |w, window, cx| match result {
            Ok(listing) => open(w, source, listing, method, window, cx),
            // Missing or stale classes: build the project once, then look again.
            Err(e) if e.kind == ide_core::error::ErrorKind::NotFound && build_first => {
                let weak = cx.entity().downgrade();
                let handle = window.window_handle();
                let then: AfterBuild = Box::new(move |ok, cx| {
                    handle
                        .update(cx, |_, window, cx| {
                            weak.update(cx, |w, cx| {
                                if ok {
                                    show_for(w, source, text, method, false, window, cx);
                                } else {
                                    w.notify(Level::Error, "Show Bytecode: the build failed.", cx);
                                }
                            })
                        })
                        .ok();
                });
                w.build().update(cx, |b, cx| b.start_then(ide_build::compile::BuildKind::Build, None, then, cx));
            }
            Err(e) if e.kind == ide_core::error::ErrorKind::NotFound => {
                let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                w.notify(Level::Warning, format!("No up-to-date class files of {name} after the build."), cx)
            }
            Err(e) => w.notify(Level::Error, format!("Show Bytecode: {}", e.message), cx),
        })
        .ok();
    })
    .detach();
}

fn open(
    ws: &mut Workspace,
    source: PathBuf,
    listing: Listing,
    method: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let key = format!("bytecode:{}", source.display());
    let backend = ws.backend().clone();
    let view = cx.new(|cx| BytecodeView::new(backend, source, listing, method, window, cx));
    let tab = crate::editor::ViewTab {
        key,
        title: format!("{name} Bytecode").into(),
        icon: "file-binary",
        view: view.into(),
    };
    ws.editors().update(cx, |a, cx| a.open_view(tab, cx));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Bytecode,
    Java,
}

pub struct BytecodeView {
    backend: Backend,
    source: PathBuf,
    classes: Vec<PathBuf>,
    bytecode: String,
    java: Option<String>,
    mode: Mode,
    busy: bool,
    error: Option<String>,
    pub state: Entity<EditorState>,
}

impl BytecodeView {
    fn new(
        backend: Backend,
        source: PathBuf,
        listing: Listing,
        method: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let text = listing.text.clone();
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .line_number(true)
                .gutter_order(theme::GUTTER_ORDER)
                .searchable(true)
                .default_value(text.clone())
        });
        state.update(cx, |s, cx| s.set_readonly(true, cx));
        if let Some(row) = method.as_deref().and_then(|m| method_row(&text, m)) {
            state.update(cx, |s, cx| s.set_cursor_position(Position::new(row as u32, 0), window, cx));
        }
        Self {
            backend,
            source,
            classes: listing.classes,
            bytecode: listing.text,
            java: None,
            mode: Mode::Bytecode,
            busy: false,
            error: None,
            state,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn busy(&self) -> bool {
        self.busy
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn classes(&self) -> &[PathBuf] {
        &self.classes
    }

    pub fn text(&self, cx: &App) -> String {
        self.state.read(cx).text().to_string()
    }

    fn show_text(&mut self, text: String, language: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            s.set_readonly(false, cx);
            s.set_value(text, window, cx);
            s.set_highlighter(language, cx);
            s.set_readonly(true, cx);
        });
        cx.notify();
    }

    /// Decompile: the outer classes as Java, from jdtls's decompiler.
    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.mode == Mode::Java {
            self.mode = Mode::Bytecode;
            let text = self.bytecode.clone();
            return self.show_text(text, "text", window, cx);
        }
        if let Some(java) = self.java.clone() {
            self.mode = Mode::Java;
            return self.show_text(java, "java", window, cx);
        }
        let outer: Vec<PathBuf> = self
            .classes
            .iter()
            .filter(|c| !c.file_stem().is_some_and(|s| s.to_string_lossy().contains('$')))
            .cloned()
            .collect();
        self.busy = true;
        self.error = None;
        cx.notify();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let mut parts = Vec::new();
            for class in outer {
                let uri = ide_lsp::path_to_uri_string(&class);
                let doc = ops::lsp::lsp_virtual_document(&host, &w, uri).await?;
                parts.push(doc.text);
            }
            Ok(parts.join("\n"))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(java) => {
                        this.java = Some(java.clone());
                        this.mode = Mode::Java;
                        this.show_text(java, "java", window, cx);
                    }
                    Err(e) => {
                        this.error = Some(format!("Cannot decompile: {}", e.message));
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }
}

impl Render for BytecodeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let name = self.source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let count = self.classes.len();
        let summary = format!("{name}: {count} class{}", if count == 1 { "" } else { "es" });
        let label = match (self.mode, self.busy) {
            (_, true) => "Decompiling\u{2026}",
            (Mode::Bytecode, false) => "Decompile",
            (Mode::Java, false) => "Show Bytecode",
        };
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(30.))
            .border_b_1()
            .border_color(p.border)
            .text_size(metrics::fs_ui())
            .child(div().flex_1().min_w_0().truncate().text_color(p.fg_secondary).child(summary))
            .children(self.error.clone().map(|e| div().min_w_0().truncate().text_color(p.danger).child(e)))
            .child(
                div()
                    .id("bytecode-decompile")
                    .debug_selector(|| "bytecode-decompile".into())
                    .px_2()
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .rounded(metrics::control_radius())
                    .border_1()
                    .border_color(p.border)
                    .when(!self.busy, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
                    .when(self.busy, |d| d.text_color(p.fg_muted))
                    .child(label)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle(window, cx))),
            );
        div().size_full().flex().flex_col().child(toolbar).child(
            div().flex_1().min_h_0().child(
                Editor::new(&self.state)
                    .readonly(true)
                    .h(relative(1.))
                    .bordered(false)
                    .text_size(crate::viewopts::code_size())
                    .line_height(crate::viewopts::code_line_height())
                    .gutter_style(theme::gutter_style(theme::palette(cx))),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_method_is_found_by_its_declaration_not_its_calls() {
        let text = "Compiled from \"Prices.kt\"\npublic final class shop.Prices {\n  public shop.Prices();\n    Code:\n       0: aload_0\n       1: invokespecial #8 // Method java/lang/Object.\"<init>\":()V\n\n  public final int total(int);\n    Code:\n       0: iload_1\n}\n";
        assert_eq!(method_row(text, "total"), Some(7));
        assert_eq!(method_row(text, "Prices"), Some(2));
        assert_eq!(method_row(text, "missing"), None);
        assert_eq!(bare_name("pages()"), "pages");
        assert_eq!(bare_name("<T> of(T) : List<T>"), "of");
        assert_eq!(bare_name("total"), "total");
    }
}
