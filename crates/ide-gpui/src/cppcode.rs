//! C / C++ in the editor tab (web `editor/lsp/semantic/cpp/generate.ts`, `unimplemented.ts`): the Generate rows of
//! a class or struct with their field chooser, and the "Function declared but never defined" inspection, whose
//! problems get Create Definition and Implement Inline as quick fixes. The code is read and written by `cppgen`.

use crate::actions::{Out, Sel};
use crate::cppgen::{self, Field, Generator, Prototype};
use crate::editor::DocView;
use crate::lsp::{Slot, pos_at};
use crate::prompt::Level;
use gpui_kit::component::input::Rope;
use gpui_kit::*;
use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

/// The producer the inspection's problems arrive under.
pub const PRODUCER: &str = "cpp-unimplemented";
/// Most prototypes one check asks about.
const MAX_PROTOTYPES: usize = 300;
const AFTER_EDIT: Duration = Duration::from_millis(1500);
const AFTER_SERVER: Duration = Duration::from_millis(500);
/// After Create Definition, until clangd sees the new definition.
const RECHECK: Duration = Duration::from_secs(1);
const RECHECKS: u8 = 10;

/// A row the IDE adds to the code action list of a C-family file.
#[derive(Clone)]
pub enum Local {
    Generate(Generator),
    CreateDefinition(Prototype),
    ImplementInline(Prototype),
}

/// What the code action list reads without borrowing the tab (it is asked while the tab updates).
#[derive(Default)]
pub struct Shared {
    path: PathBuf,
    c_language: bool,
    /// The prototypes found defined nowhere, and the text they were read from.
    found: Option<(String, Vec<Prototype>)>,
    /// The rows of the last list, by title.
    listed: Vec<(String, Local)>,
}

impl Shared {
    /// The IDE's rows of the list at `range`: the generators for Generate (`generate`), the fixes of a
    /// prototype defined nowhere for the plain list (`fixes`). Quick fixes are marked `true`.
    pub fn rows(&mut self, text: &Rope, range: Range<usize>, generate: bool, fixes: bool) -> Vec<(String, bool)> {
        let mut rows: Vec<(String, Local)> = Vec::new();
        if crate::lsp::is_c_family(&self.path) && (generate || fixes) {
            let text = text.to_string();
            if generate {
                rows.extend(
                    cppgen::entries(&text, range.start, self.c_language)
                        .into_iter()
                        .filter(|(_, disabled)| disabled.is_none())
                        .map(|(g, _)| (g.label().to_owned(), Local::Generate(g))),
                );
            }
            if fixes
                && let Some((seen, found)) = &self.found
                && *seen == text
                && let Some(p) = found.iter().find(|p| p.from <= range.end && p.to >= range.start)
            {
                if !p.templated {
                    rows.push(("Create Definition".to_owned(), Local::CreateDefinition(p.clone())));
                }
                rows.push(("Implement Inline".to_owned(), Local::ImplementInline(p.clone())));
            }
        }
        let shown = rows.iter().map(|(t, l)| (t.clone(), !matches!(l, Local::Generate(_)))).collect();
        self.listed = rows;
        shown
    }

    /// The row of the last list titled `title`.
    pub fn listed(&self, title: &str) -> Option<Local> {
        self.listed.iter().find(|(t, _)| t == title).map(|(_, l)| l.clone())
    }
}

/// The tab's part: the inspection's task and its server request.
#[derive(Default)]
pub struct State {
    task: Option<Task<()>>,
    slot: Slot,
    /// Checks still to make after Create Definition while the prototype is still reported.
    rechecks: u8,
}

fn shared<R>(view: &DocView, f: impl FnOnce(&mut Shared) -> R) -> Option<R> {
    view.provider.as_ref().map(|p| f(&mut p.cpp.borrow_mut()))
}

/// The tab opened: its file is known to the code action list.
pub fn open(view: &mut DocView, cx: &mut Context<DocView>) {
    let (path, c) = (view.path.clone(), view.language == "c");
    shared(view, |s| (s.path, s.c_language) = (path, c));
    later(view, AFTER_EDIT, cx);
}

pub fn edited(view: &mut DocView, cx: &mut Context<DocView>) {
    later(view, AFTER_EDIT, cx);
}

/// A language server's state changed: definitions found by indexing that was still running.
pub fn server_changed(view: &mut DocView, cx: &mut Context<DocView>) {
    later(view, AFTER_SERVER, cx);
}

fn diagnostic(text: &Rope, p: &Prototype) -> ide_core::Diagnostic {
    ide_core::Diagnostic {
        range: ide_core::Range::new(pos_at(text, p.from), pos_at(text, p.to)),
        severity: ide_core::Severity::Info,
        message: format!("Function '{}' is declared but never defined", p.name),
        source: Some("C/C++".into()),
        code: None,
        unnecessary: true,
        deprecated: false,
        server: None,
    }
}

/// Checks the file's prototypes after `delay`: clangd's go to definition answers a prototype with its definition
/// when its index knows one, else with the prototype itself. Nothing is decided while clangd is busy.
fn later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    if !crate::lsp::is_c_family(&view.path) || view.read_only || view.provider.is_none() {
        return;
    }
    let task = cx.spawn(async move |this, cx| {
        cx.background_executor().timer(delay).await;
        let Ok(Some((provider, text, rev, path, slot))) = this.update(cx, |v, cx| {
            let busy = v.intel.read(cx).is_busy("clangd");
            let provider = v.provider.clone().filter(|_| !busy)?;
            Some((provider, v.state.read(cx).text().clone(), v.decor.rev, v.path.clone(), v.cpp.slot.clone()))
        }) else {
            return;
        };
        let source = text.to_string();
        let protos = cx
            .background_executor()
            .spawn(async move {
                let mut all = cppgen::function_prototypes(&source);
                all.truncate(MAX_PROTOTYPES);
                (source, all)
            })
            .await;
        let (source, protos) = protos;
        let positions: Vec<ide_core::Pos> = protos.iter().map(|p| pos_at(&text, p.from)).collect();
        let answers = if positions.is_empty() {
            Ok(Vec::new())
        } else {
            let asked = positions.clone();
            let task = cx.update(|cx| {
                provider.ask(&slot, text.len(), cx, move |host, w, id, doc| async move {
                    ide_host::ops::lsp::lsp_gotos(&host, &w, id, doc, ide_lsp::types::GotoKind::Definition, asked).await
                })
            });
            task.await
        };
        let Ok(answers) = answers else { return };
        this.update(cx, |v, cx| {
            if v.decor.rev != rev || v.intel.read(cx).is_busy("clangd") {
                return;
            }
            let missing: Vec<Prototype> = protos
                .into_iter()
                .zip(&positions)
                .enumerate()
                .filter(|(i, (_, at))| cppgen::only_itself(answers.get(*i).map_or(&[], Vec::as_slice), &path, at.line))
                .map(|(_, (p, _))| p)
                .collect();
            let items = missing.iter().map(|p| diagnostic(&text, p)).collect();
            provider.publish(path.clone(), PRODUCER, items, cx);
            let again = !missing.is_empty() && v.cpp.rechecks > 0;
            provider.cpp.borrow_mut().found = Some((source, missing));
            if again {
                v.cpp.rechecks -= 1;
                later(v, RECHECK, cx);
            }
        })
        .ok();
    });
    view.cpp.task = Some(task);
}

/// Runs a row of the IDE's from the code action list.
pub fn run(view: &mut DocView, local: Local, window: &mut Window, cx: &mut Context<DocView>) {
    if view.read_only {
        return view.say(Level::Info, "Cannot modify a read-only file".into(), cx);
    }
    match local {
        Local::Generate(g) => generate(view, g, window, cx),
        Local::ImplementInline(p) => {
            let text = view.state.read(cx).text().to_string();
            let unit = view.indent.unit();
            let (edits, caret) = cppgen::implement_inline(&text, &p, &unit, cppgen::is_header(&view.path));
            apply(view, edits, caret, window, cx);
        }
        Local::CreateDefinition(p) => create_definition(view, p, window, cx),
    }
}

fn apply(
    view: &mut DocView,
    edits: Vec<(Range<usize>, String)>,
    caret: usize,
    window: &mut Window,
    cx: &mut Context<DocView>,
) {
    view.state.update(cx, |s, cx| {
        crate::actions::apply(s, Out { edits, sels: vec![Sel::caret(caret)] }, window, cx);
        s.focus(window, cx);
    });
}

fn generate(view: &mut DocView, g: Generator, window: &mut Window, cx: &mut Context<DocView>) {
    let (text, at) = {
        let s = view.state.read(cx);
        (s.text().to_string(), s.cursor())
    };
    let Some(site) = cppgen::site(&text, at, view.language == "c") else { return };
    let fields = g.candidates(&site);
    if fields.is_empty() {
        if let Some(none) = g.none() {
            return view.say(Level::Info, none.into(), cx);
        }
        let (edits, caret) = g.edits(&text, &site, &[], &view.indent.unit());
        return apply(view, edits, caret, window, cx);
    }
    let rows = fields.iter().map(|f| (f.name.clone(), f.detail())).collect();
    let needs_one = g.none().is_some();
    let write = move |view: &mut DocView, chosen: Vec<usize>, window: &mut Window, cx: &mut Context<DocView>| {
        let text = view.state.read(cx).text().to_string();
        let Some(site) = cppgen::site(&text, at, view.language == "c") else { return };
        let chosen: Vec<Field> = chosen.iter().map(|i| fields[*i].clone()).collect();
        let (edits, caret) = g.edits(&text, &site, &chosen, &view.indent.unit());
        apply(view, edits, caret, window, cx);
    };
    crate::fieldchooser::open(view, g.title().into(), rows, (true, needs_one), write, window, cx);
}

/// Create Definition: an empty definition at the end of the header's source file (found as Switch Header/Source
/// finds it), or of this file when it is a source file; the caret goes into its body.
fn create_definition(view: &mut DocView, p: Prototype, window: &mut Window, cx: &mut Context<DocView>) {
    let text = view.state.read(cx).text().to_string();
    let definition = cppgen::definition_text(&text, &p);
    let path = view.path.clone();
    let intel = view.intel.clone();
    view.ask(
        move |host, w, request, doc, _| async move {
            let target = if cppgen::is_header(&path) {
                let found = crate::headersource::switch(host.clone(), w.clone(), request, doc, path.clone()).await?;
                match found.filter(|f| cppgen::is_source(f)) {
                    Some(found) => found,
                    None => return Ok(None),
                }
            } else {
                path
            };
            let info = ide_host::ops::doc::doc_open(&host, &w, target.clone()).await?;
            ide_host::ops::doc::doc_close(&host, &w, info.id).await?;
            let rope = Rope::from(info.text.as_str());
            let end = pos_at(&rope, info.text.len());
            let (insert, caret) = cppgen::append_definition(&info.text, &definition);
            let after = Rope::from(format!("{}{insert}", info.text).as_str());
            let edit = ide_core::WorkspaceEdit {
                files: vec![ide_core::FileEdit::Edit {
                    path: target.clone().into(),
                    edits: vec![ide_core::TextEdit { range: ide_core::Range::new(end, end), new_text: insert }],
                    version: None,
                }],
                preconditions: Vec::new(),
            };
            ide_host::ops::lsp::apply_workspace_edit(&host, &w, edit).await?;
            Ok(Some((target, pos_at(&after, caret))))
        },
        move |this, found, _, cx| match found {
            Some((target, at)) => {
                intel.update(cx, |i, cx| i.open(target, Some(at), cx));
                this.cpp.rechecks = RECHECKS;
                later(this, RECHECK, cx);
            }
            None => this.say(Level::Info, "This header has no source file: use Implement Inline".into(), cx),
        },
        window,
        cx,
    );
}
