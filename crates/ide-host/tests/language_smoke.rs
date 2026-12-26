//! Language smoke tests: the everyday code intelligence of each language — completion, go to
//! definition, Find Usages, hover, diagnostics with a quick fix, an intention, rename,
//! formatting, parameter info, the Structure view, auto-import, Optimize Imports and moving a
//! file — on its `fixtures/` project, through the `ops` the app's commands call and the
//! language server the app starts by default.
//!
//! `#[ignore]`d because they need the servers installed. CI's `Language smoke` job installs
//! pinned versions and runs one language per job:
//! `cargo test -p ide-host --test language_smoke -- --ignored --exact <language>`.

mod common;

use ide_core::{ChangeSet, DocId, IdeEvent, Pos, Range, RequestId, TextChange};
use ide_host::{Host, HostConfig, ops};
use ide_lsp::types::{FormatOptions, GotoKind};
use std::collections::BTreeSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WINDOW: &str = "main";

/// `word` on the first line of `file` that contains `line`.
#[derive(Clone, Copy, Debug)]
struct At {
    file: &'static str,
    line: &'static str,
    word: &'static str,
}

const fn at(file: &'static str, line: &'static str, word: &'static str) -> At {
    At { file, line, word }
}

/// A line typed after the first line of `file` containing `after`.
#[derive(Clone, Copy, Debug)]
struct Typed {
    file: &'static str,
    after: &'static str,
    text: &'static str,
}

const fn typed(file: &'static str, after: &'static str, text: &'static str) -> Typed {
    Typed { file, after, text }
}

/// One language's checklist. Every check names what it looks for, so a failure says which
/// operation broke.
struct Checks {
    fixture: &'static str,
    /// Files written into the project copy before it opens.
    files: &'static [(&'static str, &'static str)],
    /// How long the first answer may take (project import and indexing).
    warm_up: Duration,
    /// Go to definition from the first spot lands on the second.
    definition: (At, At),
    /// Find Usages of the symbol lists usages in these files.
    references: (At, &'static [&'static str]),
    /// Hover shows this text.
    hover: (At, &'static str),
    /// Completion at the end of the typed line offers this item.
    completion: (Typed, &'static str),
    /// The typed line is reported with a diagnostic, and its quick fix applies.
    quick_fix: QuickFix,
    /// With the word selected, this intention is offered with an edit or command.
    intention: Option<(At, &'static str)>,
    /// Formatting turns the typed line into the expected one.
    format: (Typed, &'static str),
    indent: Indent,
    /// Renaming the symbol to the new name edits these files.
    rename: Option<(At, &'static str, &'static [&'static str])>,
    /// Parameter info in a call being typed: a signature naming this parameter.
    signature: Option<(Typed, &'static str)>,
    /// The Structure view of a file: these symbols, at any depth.
    outline: (&'static str, &'static [&'static str]),
    /// Completing a name the file doesn't import yet also imports it (None: the language has no imports).
    auto_import: Option<AutoImport>,
    /// Optimize Imports, with an import typed after a line.
    organize_imports: Option<(Typed, Imports)>,
    /// Moving a file updates its references: (file, new path, a file that then contains this).
    file_move: Option<(&'static str, &'static str, &'static str, &'static str)>,
}

#[derive(Clone, Copy, Debug)]
struct AutoImport {
    /// The line typed, ending in the start of the name.
    typed: Typed,
    /// The completion item.
    label: &'static str,
    /// What the item's import adds to the file.
    result: &'static str,
}

/// What Optimize Imports does with the typed import.
#[derive(Clone, Copy, Debug)]
enum Imports {
    /// Removes it (unused).
    Removed,
    /// Sorts it before this line.
    Before(&'static str),
}

#[derive(Clone, Copy, Debug)]
struct QuickFix {
    typed: Typed,
    diagnostic: &'static str,
    /// The quick fix with this title makes the file contain this text.
    fix: Option<(&'static str, &'static str)>,
}

/// The editor's indentation, sent with a format request.
#[derive(Clone, Copy, Debug)]
enum Indent {
    Spaces(u32),
    Tabs,
}

type Events = Arc<Mutex<Vec<IdeEvent>>>;

struct Smoke {
    language: &'static str,
    host: Arc<Host>,
    root: PathBuf,
    events: Events,
    warm_up: Duration,
    _tmp: tempfile::TempDir,
}

fn fixture_dir(name: &str) -> PathBuf {
    let manifest_dir =
        std::env::var_os("CARGO_MANIFEST_DIR").map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")), PathBuf::from);
    manifest_dir.join("../../fixtures").join(name)
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if matches!(name.to_str(), Some("node_modules" | "target" | "build" | ".gradle" | ".venv" | "vendor")) {
            continue;
        }
        let target = to.join(&name);
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn utf16_len(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

/// The 0-based line index and text of the first line containing `needle`.
fn find_line<'a>(text: &'a str, needle: &str, what: &str) -> (u32, &'a str) {
    text.lines()
        .enumerate()
        .find(|(_, l)| l.contains(needle))
        .map(|(i, l)| (i as u32, l))
        .unwrap_or_else(|| panic!("{what}: no line containing {needle:?}"))
}

/// The byte offset of `word` in `line`, not as part of a longer identifier (`parse` in `parser::parse`).
fn find_word(line: &str, word: &str) -> Option<usize> {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    line.match_indices(word).map(|(i, _)| i).find(|&i| {
        let before = line[..i].chars().next_back();
        let after = line[i + word.len()..].chars().next();
        !(word.starts_with(ident) && before.is_some_and(ident)) && !(word.ends_with(ident) && after.is_some_and(ident))
    })
}

impl Smoke {
    async fn start(language: &'static str, checks: &Checks) -> Self {
        Self::open(language, checks.fixture, checks.files, checks.warm_up)
    }

    fn open(language: &'static str, fixture: &str, files: &[(&'static str, &'static str)], warm_up: Duration) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap().join(fixture);
        copy_dir(&fixture_dir(fixture), &root);
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let events: Events = Arc::default();
        let app = tmp.path().join("app");
        let host = Arc::new(Host::new(HostConfig {
            sink_for: Box::new({
                let events = events.clone();
                move |_| {
                    let events = events.clone();
                    Arc::new(move |e: IdeEvent| events.lock().unwrap().push(e))
                }
            }),
            ..common::host_config(&app)
        }));
        host.trust.decide(&root, true, false).unwrap();
        host.open_project(WINDOW, &root).unwrap();
        Smoke { language, host, root, events, warm_up, _tmp: tmp }
    }

    fn fail(&self, check: &str, message: impl std::fmt::Display) -> ! {
        let servers = ops::lsp::lsp_servers(&self.host, WINDOW).unwrap_or_default();
        let servers: Vec<String> = servers.iter().map(|s| format!("{} ({:?})", s.name, s.status)).collect();
        panic!("{} — {check}: {message}\nservers: {servers:?}", self.language)
    }

    /// Retries `f` until it succeeds (servers answer emptily while importing and indexing); on
    /// timeout, fails with its last answer.
    async fn retry<T, D: std::fmt::Debug, F: Future<Output = Result<T, D>>>(
        &self,
        check: &str,
        timeout: Duration,
        mut f: impl FnMut() -> F,
    ) -> T {
        let deadline = Instant::now() + timeout;
        loop {
            let last = match f().await {
                Ok(v) => return v,
                Err(last) => last,
            };
            if Instant::now() > deadline {
                self.fail(check, format_args!("timed out after {timeout:?}; last answer: {last:?}"));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    async fn doc(&self, file: &str) -> (DocId, String) {
        let info = ops::doc::doc_open(&self.host, WINDOW, self.root.join(file)).await.unwrap();
        let info = ops::doc::doc_snapshot(&self.host, WINDOW, info.id).await.unwrap();
        (info.id, info.text)
    }

    async fn locate(&self, at: At) -> (DocId, Pos) {
        let (doc, text) = self.doc(at.file).await;
        let (line, content) = find_line(&text, at.line, at.file);
        let col = find_word(content, at.word).unwrap_or_else(|| panic!("{at:?}: word not on the line"));
        (doc, Pos::new(line, utf16_len(&content[..col])))
    }

    async fn word_range(&self, at: At) -> (DocId, Range) {
        let (doc, start) = self.locate(at).await;
        (doc, Range::new(start, Pos::new(start.line, start.col + utf16_len(at.word))))
    }

    /// Types a new line; returns the position at its end and the text before it.
    async fn type_line(&self, t: Typed) -> (DocId, Pos, String) {
        let (doc, text) = self.doc(t.file).await;
        let (line, content) = find_line(&text, t.after, t.file);
        let line_start: usize = text.lines().take(line as usize).map(|l| l.len() + 1).sum();
        let end = utf16_len(&text[..line_start + content.len()]);
        self.replace(doc, end, end, &format!("\n{}", t.text)).await;
        let col = utf16_len(t.text);
        (doc, Pos::new(line + 1, col), text)
    }

    async fn replace(&self, doc: DocId, from: u32, to: u32, insert: &str) {
        let version = ops::doc::doc_snapshot(&self.host, WINDOW, doc).await.unwrap().version;
        let changes = ChangeSet { changes: vec![TextChange { from, to, insert: insert.into() }] };
        ops::doc::doc_edit(&self.host, WINDOW, doc, version, changes).await.unwrap();
    }

    async fn restore(&self, doc: DocId, text: &str) {
        let current = ops::doc::doc_snapshot(&self.host, WINDOW, doc).await.unwrap().text;
        self.replace(doc, 0, utf16_len(&current), text).await;
    }

    fn path(&self, file: &str) -> PathBuf {
        self.root.join(file)
    }

    fn files<P: AsRef<Path>>(&self, paths: impl IntoIterator<Item = P>) -> BTreeSet<String> {
        paths
            .into_iter()
            .filter_map(|p| {
                let p = p.as_ref().strip_prefix(&self.root).ok()?;
                Some(p.to_string_lossy().replace('\\', "/"))
            })
            .collect()
    }

    async fn definition(&self, from: At, to: At) {
        let (doc, pos) = self.locate(from).await;
        let (_, target) = self.locate(to).await;
        let want = self.path(to.file);
        self.retry("go to definition", self.warm_up, || async {
            let found = ops::lsp::lsp_goto(&self.host, WINDOW, doc, pos, GotoKind::Definition).await;
            match &found {
                Ok(locs) if locs.iter().any(|l| *l.path == *want && l.range.start.line == target.line) => Ok(()),
                _ => Err(found),
            }
        })
        .await;
    }

    async fn references(&self, of: At, files: &[&str]) {
        let (doc, pos) = self.locate(of).await;
        let want: BTreeSet<String> = files.iter().map(|f| f.to_string()).collect();
        self.retry("find usages", self.warm_up, || async {
            let found = ops::lsp::lsp_references(
                &self.host,
                WINDOW,
                RequestId(1),
                doc,
                pos,
                true,
                true,
                false,
                ops::Channel::new(|_| {}),
            )
            .await;
            match &found {
                Ok(r) if want.is_subset(&self.files(r.locations.iter().map(|l| l.path.clone()))) => Ok(()),
                _ => Err(found.map(|r| self.files(r.locations.into_iter().map(|l| l.path)))),
            }
        })
        .await;
    }

    async fn hover(&self, over: At, shows: &str) {
        let (doc, pos) = self.locate(over).await;
        self.retry("hover", self.warm_up, || async {
            let found = ops::lsp::lsp_hover(&self.host, WINDOW, RequestId(2), doc, pos).await;
            match &found {
                Ok(Some(h)) if h.contents.value.contains(shows) => Ok(()),
                _ => Err(found.map(|h| h.map(|h| h.contents.value))),
            }
        })
        .await;
    }

    async fn completion(&self, line: Typed, offers: &str) {
        let (doc, pos, before) = self.type_line(line).await;
        let trigger = line.text.ends_with('.').then(|| ".".to_string());
        self.retry("completion", self.warm_up, || async {
            let found = ops::lsp::lsp_completion(
                &self.host,
                WINDOW,
                RequestId(3),
                doc,
                pos,
                trigger.clone(),
                ops::Channel::new(|_| {}),
            )
            .await;
            match &found {
                Ok(list)
                    if list.items.iter().any(|i| i.label == offers || i.filter_text.as_deref() == Some(offers)) =>
                {
                    Ok(())
                }
                _ => Err(found.map(|l| l.items.into_iter().take(30).map(|i| i.label).collect::<Vec<_>>())),
            }
        })
        .await;
        self.restore(doc, &before).await;
    }

    async fn diagnostic(&self, file: &str, message: &str) -> Range {
        let path = self.path(file);
        self.retry("diagnostics", self.warm_up, || async {
            let events = self.events.lock().unwrap();
            let latest = events.iter().rev().filter_map(|e| match e {
                IdeEvent::Diagnostics { path: p, items, source } if **p == *path => Some((source, items)),
                _ => None,
            });
            let mut seen = Vec::new();
            for (source, items) in latest {
                if let Some(d) = items.iter().find(|d| d.message.contains(message)) {
                    return Ok(d.range);
                }
                seen.push(format!("{source}: {:?}", items.iter().map(|d| &d.message).collect::<Vec<_>>()));
            }
            Err(seen.into_iter().take(4).collect::<Vec<_>>())
        })
        .await
    }

    /// The code actions over `range` (all kinds, as the ⌥⏎ popup asks), the one titled `title`.
    async fn action(&self, check: &str, doc: DocId, range: Range, title: &str) -> ide_lsp::types::CodeAction {
        let action = self
            .retry(check, self.warm_up, || async {
                let found = ops::lsp::lsp_code_actions(&self.host, WINDOW, doc, range, vec![]).await;
                match found.as_ref().ok().and_then(|a| a.iter().find(|a| a.title.contains(title))) {
                    Some(action) => Ok(action.clone()),
                    None => Err(found.map(|a| a.into_iter().map(|a| a.title).collect::<Vec<_>>())),
                }
            })
            .await;
        if action.edit.is_some() || action.command.is_some() {
            return action;
        }
        ops::lsp::lsp_resolve_code_action(&self.host, WINDOW, doc, action)
            .await
            .unwrap_or_else(|e| self.fail(check, format_args!("resolving {title:?}: {e}")))
    }

    /// Fill Missing Arguments: the server resolves a call that lacks arguments to a constructor and to a top-level
    /// function of another file, and the fill names what is missing.
    async fn kotlin_fill(&self) {
        const APP: &str = "src/main/kotlin/com/example/library/App.kt";
        let calls = [
            ("    val spare = Book(\"978\", \"Title\")", ", author = ${1:TODO()}, year = ${2:TODO()}"),
            ("    val summary = describe(\"978\")", ", copies = ${1:TODO()}"),
        ];
        for (line, expected) in calls {
            let (doc, end, original) = self.type_line(typed(APP, "val library = Library()", line)).await;
            let caret = Pos::new(end.line, end.col - 1);
            let check = "kotlin fill arguments: kotlin-lsp must resolve a call that lacks arguments";
            let fills = self
                .retry(check, self.warm_up, || {
                    ops::lsp::lsp_kotlin_fill_arguments(&self.host, WINDOW, doc, caret, false)
                })
                .await;
            let snippets: Vec<&str> = fills.iter().map(|f| f.snippet.as_str()).collect();
            if snippets != [expected] {
                self.fail(check, format_args!("{line:?} filled as {snippets:?}, expected {expected:?}"));
            }
            self.restore(doc, &original).await;
        }
    }

    async fn quick_fix(&self, q: QuickFix) {
        let (doc, _, before) = self.type_line(q.typed).await;
        let range = self.diagnostic(q.typed.file, q.diagnostic).await;
        if let Some((title, result)) = q.fix {
            assert!(!before.contains(result), "{q:?}: the file already contains the result");
            let action = self.action("quick fix", doc, range, title).await;
            ops::lsp::lsp_execute_code_action(&self.host, WINDOW, RequestId(4), doc, action, vec![])
                .await
                .unwrap_or_else(|e| self.fail("quick fix", format_args!("applying {title:?}: {e}")));
            self.retry("quick fix", Duration::from_secs(10), || async {
                let text = self.doc(q.typed.file).await.1;
                if text.contains(result) { Ok(()) } else { Err(text) }
            })
            .await;
        }
        self.restore(doc, &before).await;
    }

    async fn intention(&self, on: At, title: &str) {
        let (doc, range) = self.word_range(on).await;
        let action = self.action("intention", doc, range, title).await;
        let edits = action.edit.as_ref().is_some_and(|e| !e.files.is_empty());
        if !edits && action.command.is_none() {
            self.fail("intention", format_args!("{title:?} has neither an edit nor a command: {action:?}"));
        }
    }

    async fn format(&self, line: Typed, indent: Indent, formatted: &str) {
        let (doc, _, before) = self.type_line(line).await;
        assert!(!before.lines().any(|l| l == formatted), "{line:?}: the file already has {formatted:?}");
        let (tab_size, insert_spaces) = match indent {
            Indent::Spaces(n) => (n, true),
            Indent::Tabs => (4, false),
        };
        let options = FormatOptions { tab_size, insert_spaces, on_save: false, tool: None };
        let text = self
            .retry("format", self.warm_up, || async {
                let edits = ops::lsp::lsp_format(&self.host, WINDOW, doc, None, options.clone()).await;
                let text = self.doc(line.file).await.1;
                let mut document = ide_text::Document::new(&text);
                match &edits {
                    Ok(edits) if !edits.is_empty() && document.apply_edits(edits).is_ok() => Ok(document.text()),
                    _ => Err(edits),
                }
            })
            .await;
        if !text.lines().any(|l| l == formatted) {
            self.fail("format", format_args!("no line {formatted:?} in:\n{text}"));
        }
        self.restore(doc, &before).await;
    }

    async fn rename(&self, symbol: At, to: &str, files: &[&str]) {
        let (doc, pos) = self.locate(symbol).await;
        let prepared = ops::lsp::lsp_prepare_rename(&self.host, WINDOW, doc, pos).await;
        if !matches!(prepared, Ok(Some(_))) {
            self.fail("rename", format_args!("prepare rename: {prepared:?}"));
        }
        let renamed = ops::lsp::lsp_rename(&self.host, WINDOW, RequestId(5), doc, pos, to.into())
            .await
            .unwrap_or_else(|e| self.fail("rename", e));
        let edited = self.files(renamed.edit.files.iter().filter_map(|f| match f {
            ide_core::FileEdit::Edit { path, .. } => Some(path.clone()),
            _ => None,
        }));
        let want: BTreeSet<String> = files.iter().map(|f| f.to_string()).collect();
        if !want.is_subset(&edited) {
            self.fail("rename", format_args!("edits {edited:?}, expected at least {want:?}: {:?}", renamed.edit));
        }
        let mut before = Vec::new();
        for file in files {
            before.push(self.doc(file).await.1.matches(to).count());
        }
        ops::lsp::apply_workspace_edit(&self.host, WINDOW, renamed.edit)
            .await
            .unwrap_or_else(|e| self.fail("rename", format_args!("applying the edit: {e}")));
        for (file, before) in files.iter().zip(before) {
            if self.doc(file).await.1.matches(to).count() <= before {
                self.fail("rename", format_args!("{file} has no new {to:?} after the rename"));
            }
        }
    }

    async fn signature(&self, call: Typed, parameter: &str) {
        let (doc, pos, before) = self.type_line(call).await;
        self.retry("parameter info", self.warm_up, || async {
            let found = ops::lsp::lsp_signature_help(&self.host, WINDOW, doc, pos).await;
            match &found {
                Ok(Some(h)) if h.signatures.iter().any(|s| s.label.contains(parameter)) => Ok(()),
                _ => Err(found.map(|h| h.map(|h| h.signatures.into_iter().map(|s| s.label).collect::<Vec<_>>()))),
            }
        })
        .await;
        self.restore(doc, &before).await;
    }

    async fn outline(&self, file: &str, symbols: &[&str]) {
        let (doc, _) = self.doc(file).await;
        fn names(items: &[ide_core::OutlineItem], out: &mut BTreeSet<String>) {
            for item in items {
                out.insert(item.name.clone());
                names(&item.children, out);
            }
        }
        self.retry("structure", self.warm_up, || async {
            let found = ops::doc::doc_outline(&self.host, WINDOW, doc).await;
            let mut shown = BTreeSet::new();
            if let Ok(items) = &found {
                names(items, &mut shown);
            }
            if symbols.iter().all(|s| shown.contains(*s)) { Ok(()) } else { Err(shown) }
        })
        .await;
    }

    async fn auto_import(&self, a: AutoImport) {
        let (doc, pos, before) = self.type_line(a.typed).await;
        assert!(!before.contains(a.result), "{a:?}: the file already contains the result");
        self.retry("auto-import completion", self.warm_up, || async {
            let list =
                ops::lsp::lsp_completion(&self.host, WINDOW, RequestId(6), doc, pos, None, ops::Channel::new(|_| {}))
                    .await;
            let items = match &list {
                Ok(l) => l.items.iter().filter(|i| i.label == a.label).cloned().collect::<Vec<_>>(),
                Err(e) => return Err(format!("{e}")),
            };
            let text = self.doc(a.typed.file).await.1;
            let mut imports = Vec::new();
            for item in items {
                // Servers compute the import when the item is resolved (on selection).
                let item = if item.additional_edits.is_empty() {
                    ops::lsp::lsp_resolve_completion(&self.host, WINDOW, doc, item.clone()).await.unwrap_or(item)
                } else {
                    item
                };
                let mut document = ide_text::Document::new(&text);
                if document.apply_edits(&item.additional_edits).is_ok() && document.text().contains(a.result) {
                    return Ok(());
                }
                // Or accepting it runs a server command that edits the file (kotlin-lsp).
                if let Some(command) = item.command.clone() {
                    let ran = ops::lsp::lsp_execute_command(&self.host, WINDOW, doc, command).await;
                    let text = self.doc(a.typed.file).await.1;
                    if ran.is_ok() && text.contains(a.result) {
                        return Ok(());
                    }
                }
                imports.push(format!("{:?} {:?}", item.additional_edits, item.command));
            }
            let labels: Vec<String> = list.map(|l| l.items.into_iter().take(20).map(|i| i.label).collect()).unwrap();
            Err(format!("{:?} items' imports: {imports:?}; items: {labels:?}", a.label))
        })
        .await;
        self.restore(doc, &before).await;
    }

    /// Completion at the end of the typed line, once it offers the auto-import `control`, has
    /// none labelled `label`.
    async fn not_offered(&self, typed: Typed, label: &str, control: &str) {
        let (doc, pos, before) = self.type_line(typed).await;
        self.retry("completion without the item", self.warm_up, || async {
            let list =
                ops::lsp::lsp_completion(&self.host, WINDOW, RequestId(7), doc, pos, None, ops::Channel::new(|_| {}))
                    .await;
            let labels: Vec<String> = match list {
                Ok(l) => l.items.into_iter().map(|i| i.label).collect(),
                Err(e) => vec![e.to_string()],
            };
            let has = |name: &str| labels.iter().any(|l| l == name);
            if has(control) && !has(label) { Ok(()) } else { Err(labels) }
        })
        .await;
        self.restore(doc, &before).await;
    }

    async fn organize_imports(&self, import: Typed, expect: Imports) {
        let (doc, _, before) = self.type_line(import).await;
        let typed = import.text.trim();
        let organized = |text: &str| match expect {
            Imports::Removed => !text.lines().any(|l| l.trim() == typed),
            Imports::Before(line) => {
                let at = |needle: &str| text.lines().position(|l| l.trim() == needle);
                matches!((at(typed), at(line)), (Some(a), Some(b)) if a < b)
            }
        };
        self.retry("optimize imports", self.warm_up, || async {
            let text = self.doc(import.file).await.1;
            // The whole file, as Optimize Imports asks (positions past the end fail on jdtls).
            let last = text.split('\n').count() as u32 - 1;
            let whole = Range::new(Pos::new(0, 0), Pos::new(last, utf16_len(text.rsplit('\n').next().unwrap_or(""))));
            let kind = "source.organizeImports".to_string();
            let found = ops::lsp::lsp_code_actions(&self.host, WINDOW, doc, whole, vec![kind.clone()]).await;
            let actions: Vec<_> = match &found {
                Ok(a) => a.iter().filter(|a| a.kind.as_ref().is_some_and(|k| k.starts_with(&kind))).cloned().collect(),
                Err(e) => return Err(format!("{e}")),
            };
            let Some(action) = actions.iter().find(|a| a.is_preferred).or(actions.first()).cloned() else {
                return Err(format!(
                    "no {kind} action: {:?}",
                    found.map(|a| a.into_iter().map(|a| a.title).collect::<Vec<_>>())
                ));
            };
            ops::lsp::lsp_apply_code_action(&self.host, WINDOW, doc, action).await.map_err(|e| e.to_string())?;
            let text = self.doc(import.file).await.1;
            if organized(&text) { Ok(()) } else { Err(text) }
        })
        .await;
        self.restore(doc, &before).await;
    }

    async fn file_move(&self, from: &str, to: &str, referencing: &str, result: &str) {
        // The servers know the referencing file (opened, as in an editor).
        let _ = self.doc(referencing).await;
        let moves = vec![ide_workspace::FileMove { from: self.path(from).into(), to: self.path(to).into() }];
        let edit = self
            .retry("move file", self.warm_up, || async {
                let found =
                    ops::refactor::refactor_file_move_edits(&self.host, WINDOW, RequestId(7), moves.clone()).await;
                let want = self.path(referencing);
                match &found {
                    Ok(e)
                        if e.edit
                            .files
                            .iter()
                            .any(|f| matches!(f, ide_core::FileEdit::Edit { path, .. } if **path == *want)) =>
                    {
                        Ok(e.edit.clone())
                    }
                    _ => Err(found),
                }
            })
            .await;
        ops::refactor::refactor_move_files(&self.host, WINDOW, moves, edit, "Move".into())
            .await
            .unwrap_or_else(|e| self.fail("move file", e));
        if !self.path(to).is_file() {
            self.fail("move file", format_args!("{to} doesn't exist after the move"));
        }
        let text = self.doc(referencing).await.1;
        if !text.contains(result) {
            self.fail("move file", format_args!("{referencing} has no {result:?} after the move:\n{text}"));
        }
    }

    async fn run(&self, c: &Checks) {
        self.definition(c.definition.0, c.definition.1).await;
        self.references(c.references.0, c.references.1).await;
        self.hover(c.hover.0, c.hover.1).await;
        self.completion(c.completion.0, c.completion.1).await;
        self.quick_fix(c.quick_fix).await;
        if let Some((on, title)) = c.intention {
            self.intention(on, title).await;
        }
        self.format(c.format.0, c.indent, c.format.1).await;
        if let Some((typed, parameter)) = c.signature {
            self.signature(typed, parameter).await;
        }
        self.outline(c.outline.0, c.outline.1).await;
        if let Some(import) = c.auto_import {
            self.auto_import(import).await;
        }
        if let Some((import, expect)) = c.organize_imports {
            self.organize_imports(import, expect).await;
        }
        if let Some((symbol, to, files)) = c.rename {
            self.rename(symbol, to, files).await;
        }
        // Last: it moves a file the other checks use.
        if let Some((from, to, referencing, result)) = c.file_move {
            self.file_move(from, to, referencing, result).await;
        }
        let shutdown = self.host.project(WINDOW).unwrap().lsp.clone();
        let _ = tokio::time::timeout(Duration::from_secs(20), shutdown.shutdown_all()).await;
    }
}

async fn smoke(language: &'static str, checks: Checks) {
    let smoke = Smoke::start(language, &checks).await;
    smoke.run(&checks).await;
}

const TYPESCRIPT: Checks = Checks {
    fixture: "ts-app",
    files: &[],
    warm_up: Duration::from_secs(120),
    definition: (
        at("src/index.ts", "Total: ${formatMoney(total)}", "formatMoney"),
        at("src/money.ts", "export function formatMoney", "formatMoney"),
    ),
    references: (at("src/money.ts", "export function formatMoney", "formatMoney"), &["src/index.ts", "src/money.ts"]),
    hover: (at("src/index.ts", "price: cents(8999)", "cents"), "cents(value: number): Cents"),
    completion: (typed("src/index.ts", "const total = cart.total();", "  cart."), "applyDiscount"),
    quick_fix: QuickFix {
        typed: typed("src/index.ts", "const total = cart.total();", "  console.log(addMoney(total, total));"),
        diagnostic: "Cannot find name 'addMoney'",
        fix: Some(("import from \"./money.ts\"", "import { addMoney, cents, formatMoney } from \"./money.ts\";")),
    },
    intention: Some((at("src/index.ts", "const total = cart.total();", "cart.total()"), "Extract to constant")),
    format: (
        typed("src/index.ts", "const total = cart.total();", "  const  shown={total,count:cart.count}"),
        "  const shown = { total, count: cart.count }",
    ),
    indent: Indent::Spaces(2),
    rename: Some((
        // From a usage in another file: the declaration is renamed too, not aliased in the import.
        at("src/index.ts", "Total: ${formatMoney(total)}", "formatMoney"),
        "formatPrice",
        &["src/index.ts", "src/money.ts"],
    )),
    signature: Some((typed("src/index.ts", "const total = cart.total();", "  cart.add("), "product")),
    outline: ("src/cart.ts", &["Cart", "add", "total"]),
    auto_import: Some(AutoImport {
        typed: typed("src/index.ts", "const total = cart.total();", "  addMon"),
        label: "addMoney",
        result: "addMoney",
    }),
    organize_imports: Some((
        typed(
            "src/index.ts",
            "import { cents, formatMoney } from \"./money.ts\";",
            "import { readFileSync } from \"node:fs\";",
        ),
        Imports::Removed,
    )),
    file_move: Some(("src/money.ts", "src/lib/money.ts", "src/index.ts", "\"./lib/money.ts\"")),
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs vtsls"]
async fn typescript() {
    smoke("typescript", TYPESCRIPT).await;
}

/// Plain JavaScript (CommonJS with JSDoc types, `checkJs` from `jsconfig.json`), the server the
/// TypeScript checklist uses.
const JAVASCRIPT: Checks = Checks {
    fixture: "js-app",
    files: &[],
    warm_up: Duration::from_secs(120),
    definition: (
        at("src/main.js", "Balance: ${formatMoney(balance)}", "formatMoney"),
        at("src/money.js", "function formatMoney", "formatMoney"),
    ),
    // From a call: tsserver doesn't follow a declaration into `const { name } = require(...)` bindings.
    references: (
        at("src/main.js", "Balance: ${formatMoney(balance)}", "formatMoney"),
        &["src/main.js", "src/money.js"],
    ),
    hover: (at("src/main.js", "record('coffee', cents(450))", "cents"), "cents(value: number): number"),
    completion: (typed("src/main.js", "const balance = ledger.balance();", "ledger."), "record"),
    quick_fix: QuickFix {
        typed: typed("src/main.js", "const balance = ledger.balance();", "console.log(addMoney(balance, balance));"),
        diagnostic: "Cannot find name 'addMoney'",
        fix: Some(("Update import from \"./money\"", "const { cents, formatMoney, addMoney } = require('./money');")),
    },
    intention: Some((
        at("src/main.js", "const balance = ledger.balance();", "ledger.balance()"),
        "Extract to constant",
    )),
    format: (
        typed("src/main.js", "const balance = ledger.balance();", "const  shown={balance,count:ledger.count}"),
        "const shown = { balance, count: ledger.count };",
    ),
    indent: Indent::Spaces(2),
    rename: Some((
        at("src/main.js", "Balance: ${formatMoney(balance)}", "formatMoney"),
        "formatPrice",
        &["src/main.js", "src/money.js"],
    )),
    signature: Some((typed("src/main.js", "const balance = ledger.balance();", "ledger.record("), "label")),
    outline: ("src/ledger.js", &["Ledger", "record", "balance", "entries"]),
    auto_import: Some(AutoImport {
        typed: typed("src/ledger.js", "const { addMoney } = require('./money');", "formatMon"),
        label: "formatMoney",
        result: "formatMoney",
    }),
    organize_imports: None,
    file_move: Some(("src/money.js", "src/lib/money.js", "src/main.js", "'./lib/money'")),
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs vtsls or typescript-language-server"]
async fn javascript() {
    smoke("javascript", JAVASCRIPT).await;
}

/// An ES module importing the CommonJS ones, and JSX: definition across `import`, hover of a
/// JSDoc-typed JSX prop, the Structure of a component file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs vtsls or typescript-language-server"]
async fn javascript_modules_and_jsx() {
    let smoke = Smoke::start("javascript", &JAVASCRIPT).await;
    smoke
        .definition(
            at("src/report/summary.mjs", "new Ledger()", "Ledger"),
            at("src/ledger.js", "class Ledger", "Ledger"),
        )
        .await;
    smoke
        .definition(
            at("src/report/summary.mjs", "money.formatMoney(", "formatMoney"),
            at("src/money.js", "function formatMoney", "formatMoney"),
        )
        .await;
    smoke.hover(at("src/components/Badge.jsx", "<Badge label=", "label"), "label: string").await;
    smoke.outline("src/components/Badge.jsx", &["Badge", "BadgeList"]).await;
    let shutdown = smoke.host.project(WINDOW).unwrap().lsp.clone();
    let _ = tokio::time::timeout(Duration::from_secs(20), shutdown.shutdown_all()).await;
}

/// Code Style › TypeScript › Imports (#6072): each change reaches the running vtsls, and its
/// auto-imports follow it: relative or path alias, `/index` or not, and excluded files and
/// specifiers left out.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs vtsls"]
async fn typescript_import_style() {
    let checks = Checks {
        files: &[
            (
                "tsconfig.json",
                r#"{"compilerOptions": {"module": "ESNext", "moduleResolution": "Bundler", "strict": true,
                    "noEmit": true, "allowImportingTsExtensions": true, "paths": {"@/*": ["./src/*"]}},
                    "include": ["src"]}"#,
            ),
            ("src/lib/alpha.ts", "export function alphaHelper(): number {\n  return 1;\n}\n"),
            // Never excluded, and matching what is typed (tsserver offers only those): the
            // auto-import candidates are in the completion list.
            ("src/lib/betaWord.ts", "export function betaWord(): number {\n  return 3;\n}\n"),
            ("src/lib/hints.ts", "export function alphaHint(): number {\n  return 4;\n}\n"),
            ("src/app/components/index.ts", "export function betaWidget(): number {\n  return 2;\n}\n"),
            ("src/app/main.ts", "export const ready = true;\n"),
            ("src/app/other.ts", "export const other = true;\n"),
            ("src/app/third.ts", "export const third = true;\n"),
            ("src/app/fourth.ts", "export const fourth = true;\n"),
            ("src/app/fifth.ts", "export const fifth = true;\n"),
        ],
        ..TYPESCRIPT
    };
    let smoke = Smoke::start("typescript", &checks).await;
    let lsp = smoke.host.project(WINDOW).unwrap().lsp.clone();
    // Returns once vtsls has the change. A completion that runs before it fills tsserver's
    // module specifier cache for that file under the old preferences, and that cache is keyed
    // without `autoImportSpecifierExcludeRegexes`, so the file keeps the old answer.
    let set = async |key: &str, value: &str| {
        let scope = ide_workspace::settings::SettingsScope::Project;
        let key = format!("editor.codeStyle.languages.typescript.{key}");
        ops::project::settings_set(&smoke.host, WINDOW, scope, key, value.into()).unwrap();
        lsp.reconfigure().await;
    };
    let alpha = typed("src/app/main.ts", "export const ready", "alphaH");
    let beta = typed("src/app/main.ts", "export const ready", "betaW");
    let import = |typed, label, result| AutoImport { typed, label, result };

    set("importModuleSpecifier", r#""relative""#).await;
    smoke.auto_import(import(alpha, "alphaHelper", r#"from "../lib/alpha""#)).await;
    set("importModuleSpecifier", r#""non-relative""#).await;
    smoke.auto_import(import(alpha, "alphaHelper", r#"from "@/lib/alpha""#)).await;

    set("importModuleSpecifier", r#""relative""#).await;
    set("importModuleSpecifierEnding", r#""index""#).await;
    smoke.auto_import(import(beta, "betaWidget", r#"from "./components/index""#)).await;
    set("importModuleSpecifierEnding", r#""minimal""#).await;
    smoke.auto_import(import(beta, "betaWidget", r#"from "./components""#)).await;

    // tsserver keeps the auto-import candidates of the file it last completed in until the
    // program changes; other files see an exclusion at once.
    set("autoImportFileExcludePatterns", r#"["**/index.ts"]"#).await;
    smoke.not_offered(typed("src/app/other.ts", "export const other", "betaW"), "betaWidget", "betaWord").await;
    set("autoImportSpecifierExcludeRegexes", r#"["lib/alpha$"]"#).await;
    smoke.not_offered(typed("src/app/third.ts", "export const third", "alphaH"), "alphaHelper", "alphaHint").await;

    // Emptied lists reach the server too: the symbols are offered again.
    set("autoImportFileExcludePatterns", "[]").await;
    let beta = typed("src/app/fourth.ts", "export const fourth", "betaW");
    smoke.auto_import(import(beta, "betaWidget", r#"from "./components""#)).await;
    set("autoImportSpecifierExcludeRegexes", "[]").await;
    let alpha = typed("src/app/fifth.ts", "export const fifth", "alphaH");
    smoke.auto_import(import(alpha, "alphaHelper", r#"from "../lib/alpha""#)).await;
}

/// The latest `tsc` diagnostics of `path` (Problems › TypeScript Project Errors), `None` before any.
#[cfg(unix)]
fn tsc_errors(events: &Events, path: &Path) -> Option<Vec<String>> {
    events.lock().unwrap().iter().rev().find_map(|e| match e {
        IdeEvent::Diagnostics { path: p, source, items } if source == "tsc" && **p == *path => {
            Some(items.iter().map(|d| d.message.clone()).collect())
        }
        _ => None,
    })
}

/// Problems › TypeScript Project Errors (#6073): the project's own `tsc --watch` reports the error
/// an edit of one file causes in another that is not open, holds it back while that file is open,
/// clears it once fixed, checks a solution with project references as well, and writes nothing
/// into the project. TypeScript comes from `OPENIDEA_SMOKE_TYPESCRIPT` (a `typescript` package
/// folder), else the global npm install.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs typescript"]
async fn typescript_project_errors() {
    let typescript = std::env::var_os("OPENIDEA_SMOKE_TYPESCRIPT").map_or_else(
        || {
            let out = std::process::Command::new("npm").args(["root", "-g"]).output().expect("npm root -g");
            PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()).join("typescript")
        },
        PathBuf::from,
    );
    assert!(typescript.join("bin/tsc").is_file(), "no TypeScript in {}", typescript.display());
    let checks = Checks {
        files: &[
            // Fails from the start: its error marks the end of the first compilation.
            ("src/probe.ts", "export const probe: number = \"x\";\n"),
            ("packages/tsconfig.json", r#"{"files": [], "references": [{"path": "./core"}, {"path": "./app"}]}"#),
            (
                "packages/core/tsconfig.json",
                r#"{"compilerOptions": {"composite": true, "strict": true, "outDir": "out"}}"#,
            ),
            ("packages/core/index.ts", "export const version: number = 1;\n"),
            (
                "packages/app/tsconfig.json",
                r#"{"compilerOptions": {"composite": true, "strict": true, "outDir": "out"}, "references": [{"path": "../core"}]}"#,
            ),
            (
                "packages/app/index.ts",
                "import { version } from \"../core/index\";\nexport const label: string = version;\n",
            ),
        ],
        ..TYPESCRIPT
    };
    let smoke = Smoke::start("typescript", &checks).await;
    let root = smoke.root.clone();
    std::fs::create_dir_all(root.join("node_modules/.bin")).unwrap();
    std::os::unix::fs::symlink(&typescript, root.join("node_modules/typescript")).unwrap();
    std::os::unix::fs::symlink("../typescript/bin/tsc", root.join("node_modules/.bin/tsc")).unwrap();
    async fn wait(what: &str, ok: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !ok() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    let errors = |file: &str| tsc_errors(&smoke.events, &root.join(file));
    let has = |file: &'static str, text: &'static str| {
        move || errors(file).is_some_and(|e| e.iter().any(|m| m.contains(text)))
    };
    let clear = |file: &'static str| move || errors(file).is_some_and(|e| e.is_empty());
    let set = |on: bool| {
        let scope = ide_workspace::settings::SettingsScope::Project;
        ops::project::settings_set(
            &smoke.host,
            WINDOW,
            scope,
            "languages.typescript.watchProblems".into(),
            on.to_string(),
        )
        .unwrap();
    };

    set(true);
    wait("the first compilation", has("src/probe.ts", "not assignable")).await;
    wait("the solution's error", has("packages/app/index.ts", "not assignable to type 'string'")).await;

    // Renaming an export in money.ts breaks index.ts, which is not open.
    let money = root.join("src/money.ts");
    let original = std::fs::read_to_string(&money).unwrap();
    std::fs::write(&money, original.replace("export function formatMoney", "export function formatPrice")).unwrap();
    wait("index.ts to break", has("src/index.ts", "formatMoney")).await;
    assert_eq!(errors("src/money.ts"), None, "the edited file itself is fine");

    // Open, it shows the language server's errors only; closed again, the watcher's.
    let doc = ops::doc::doc_open(&smoke.host, WINDOW, root.join("src/index.ts")).await.unwrap();
    wait("index.ts held back while open", clear("src/index.ts")).await;
    ops::doc::doc_close(&smoke.host, WINDOW, doc.id).await.unwrap();
    wait("index.ts back once closed", has("src/index.ts", "formatMoney")).await;

    std::fs::write(&money, &original).unwrap();
    // The fixture's own error (an unused function) stays.
    let fixed =
        move || errors("src/index.ts").is_some_and(|e| !e.is_empty() && !e.iter().any(|m| m.contains("formatMoney")));
    wait("index.ts fixed", fixed).await;

    set(false);
    wait("every error cleared", || {
        ["src/probe.ts", "src/index.ts", "packages/app/index.ts"].into_iter().all(|f| clear(f)())
    })
    .await;

    // A background check writes nothing into the project: no `.js`, `.d.ts` or `.tsbuildinfo`.
    fn outputs(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if entry.file_name() == "node_modules" {
                continue;
            }
            if path.is_dir() {
                outputs(&path, out);
            } else if [".js", ".d.ts", ".tsbuildinfo"].iter().any(|ext| path.to_string_lossy().ends_with(ext)) {
                out.push(path);
            }
        }
    }
    let mut written = Vec::new();
    outputs(&root, &mut written);
    assert_eq!(written, Vec::<PathBuf>::new());
}

const PYTHON: Checks = Checks {
    fixture: "python-app",
    // Ruff (lint, quick fixes, formatting) starts in projects configured for it.
    files: &[("ruff.toml", "")],
    warm_up: Duration::from_secs(120),
    definition: (
        at("src/tasks/cli.py", "tasks = TaskList()", "TaskList"),
        at("src/tasks/models.py", "class TaskList:", "TaskList"),
    ),
    references: (
        at("src/tasks/models.py", "class TaskList:", "TaskList"),
        &["src/tasks/cli.py", "src/tasks/models.py"],
    ),
    hover: (at("src/tasks/cli.py", "tasks.add(\"Write release notes\"", "add"), "def add("),
    completion: (typed("src/tasks/cli.py", "tasks = build_demo()", "    tasks."), "pending"),
    quick_fix: QuickFix {
        typed: typed("src/tasks/cli.py", "tasks = build_demo()", "    print(Task)"),
        diagnostic: "\"Task\" is not defined",
        fix: Some(("from .models import Task", "from .models import Priority, Task, TaskList")),
    },
    // basedpyright has no refactorings; Ruff's fixes are the Python intentions.
    intention: Some((at("src/tasks/models.py", "import os", "os"), "Remove unused import")),
    format: (
        typed("src/tasks/cli.py", "tasks = build_demo()", "    shown2 = {'a':1,'b':  2}"),
        "    shown2 = {\"a\": 1, \"b\": 2}",
    ),
    indent: Indent::Spaces(4),
    rename: Some((
        at("src/tasks/models.py", "class TaskList:", "TaskList"),
        "TaskBoard",
        &["src/tasks/cli.py", "src/tasks/models.py"],
    )),
    signature: Some((typed("src/tasks/cli.py", "tasks = build_demo()", "    tasks.add("), "title")),
    outline: ("src/tasks/models.py", &["Priority", "Task", "TaskList", "pending"]),
    auto_import: Some(AutoImport {
        typed: typed("src/tasks/cli.py", "tasks = build_demo()", "    stamp = datetim"),
        label: "datetime",
        result: "import datetime",
    }),
    organize_imports: Some((
        typed("src/tasks/models.py", "from enum import IntEnum", "import abc"),
        Imports::Before("import os"),
    )),
    // basedpyright has no `workspace/willRenameFiles`: the IDE rewrites the imports.
    file_move: Some(("src/tasks/models.py", "src/tasks/domain.py", "src/tasks/cli.py", "from .domain import")),
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs basedpyright and ruff"]
async fn python() {
    smoke("python", PYTHON).await;
}

const RUST: Checks = Checks {
    fixture: "rust-app",
    files: &[],
    warm_up: Duration::from_secs(180),
    definition: (
        at("src/main.rs", "match parser::parse(SAMPLE)", "parse"),
        at("src/parser.rs", "pub fn parse(text: &str)", "parse"),
    ),
    references: (at("src/parser.rs", "pub fn parse(text: &str)", "parse"), &["src/main.rs", "src/parser.rs"]),
    hover: (at("src/main.rs", "inventory.take(&Sku", "take"), "pub fn take("),
    completion: (typed("src/main.rs", "let mut inventory = Inventory::new();", "    inventory."), "low_stock"),
    quick_fix: QuickFix {
        // rust-analyzer's own analysis, pulled as the file changes (no save, no `cargo check`).
        typed: typed(
            "src/main.rs",
            "let mut inventory = Inventory::new();",
            "    let _blank = parser::ParseError { line: 1 };",
        ),
        diagnostic: "missing structure fields",
        fix: Some(("Fill struct fields", "ParseError { line: 1, message")),
    },
    intention: Some((
        at("src/main.rs", "match parser::parse(SAMPLE)", "parser::parse(SAMPLE)"),
        "Extract into variable",
    )),
    format: (
        typed("src/main.rs", "let mut inventory = Inventory::new();", "    let  _spaced=( 1,2 );"),
        "    let _spaced = (1, 2);",
    ),
    indent: Indent::Spaces(4),
    rename: Some((
        at("src/parser.rs", "pub fn parse(text: &str)", "parse"),
        "parse_all",
        &["src/main.rs", "src/parser.rs"],
    )),
    signature: Some((typed("src/main.rs", "let mut inventory = Inventory::new();", "    inventory.take("), "sku")),
    outline: ("src/lib.rs", &["Inventory", "Item", "take"]),
    auto_import: Some(AutoImport {
        typed: typed("src/main.rs", "let mut inventory = Inventory::new();", "    let _seen = HashSe"),
        label: "HashSet",
        result: "use std::collections::HashSet;",
    }),
    // rust-analyzer has no `source.organizeImports`.
    organize_imports: None,
    file_move: Some(("src/parser.rs", "src/csv.rs", "src/lib.rs", "pub mod csv;")),
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs rust-analyzer"]
async fn rust() {
    smoke("rust", RUST).await;
}

const GO: Checks = Checks {
    fixture: "go-app",
    files: &[],
    warm_up: Duration::from_secs(180),
    definition: (
        at("cmd/server/main.go", "s := store.New()", "New"),
        at("internal/store/store.go", "func New() *Store", "New"),
    ),
    references: (
        at("internal/store/store.go", "func New() *Store", "New"),
        &["cmd/server/main.go", "internal/store/store.go"],
    ),
    hover: (
        at("cmd/server/main.go", "writeJSON(w, s.Search(", "Search"),
        "func (s *store.Store) Search(q string) []store.Note",
    ),
    completion: (typed("cmd/server/main.go", "s := store.New()", "\ts."), "Create"),
    quick_fix: QuickFix {
        typed: typed("cmd/server/main.go", "s := store.New()", "\tfmt.Println(s)"),
        diagnostic: "undefined: fmt",
        fix: Some(("\"fmt\"", "\t\"fmt\"")),
    },
    intention: Some((at("cmd/server/main.go", "s := store.New()", "store.New()"), "Extract")),
    format: (typed("cmd/server/main.go", "s := store.New()", "\t_ =  []int{1,2}"), "\t_ = []int{1, 2}"),
    indent: Indent::Tabs,
    rename: Some((
        at("internal/store/store.go", "func New() *Store", "New"),
        "Open",
        &["cmd/server/main.go", "internal/store/store.go"],
    )),
    signature: Some((typed("cmd/server/main.go", "s := store.New()", "\ts.Create("), "title")),
    outline: ("internal/store/store.go", &["Store", "New", "(*Store).Create"]),
    auto_import: Some(AutoImport {
        typed: typed("cmd/server/main.go", "s := store.New()", "\t_ = strings.ToUpp"),
        label: "ToUpper",
        result: "\t\"strings\"",
    }),
    organize_imports: Some((typed("cmd/server/main.go", "\"strconv\"", "\t\"sort\""), Imports::Removed)),
    // gopls renames packages, not files: moving a Go file changes no references.
    file_move: None,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs gopls"]
async fn go() {
    smoke("go", GO).await;
    go_templates_find_named_templates_in_unopened_files().await;
    go_templates_leave_out_helm_charts().await;
    go_templates_follow_the_users_extensions().await;
    go_templates_stay_unfound_when_the_user_turns_them_off().await;
}

const GO_TEMPLATES: Checks = Checks {
    files: &[
        ("web/page.gotmpl", "{{template \"row\" .}}\n"),
        ("web/rows.gotmpl", "{{define \"row\"}}<li>{{.}}</li>{{end}}\n"),
        ("web/card.tmpl", "{{template \"badge\" .}}\n"),
        ("web/badges.tmpl", "{{define \"badge\"}}<b>{{.}}</b>{{end}}\n"),
        ("web/tags.gotmpl", "{{template \"tag\" .}}\n"),
        ("web/tag.tpl2", "{{define \"tag\"}}<i>{{.}}</i>{{end}}\n"),
        ("web/broken.gotmpl", "{{define \"broken\"}}{{if}}\n"),
        ("chart/Chart.yaml", "apiVersion: v2\nname: demo\nversion: 0.1.0\n"),
        ("chart/templates/_helpers.tmpl", "{{define \"row\"}}{{include \"demo.name\" . | quote}}{{end}}\n"),
        ("chart/templates/config.gotmpl", "{{toYaml .Values | nindent 2}} {{if}}\n"),
    ],
    ..GO
};

impl Smoke {
    async fn template_definition(&self, from: &'static str, name: &'static str) -> BTreeSet<String> {
        let (doc, pos) = self.locate(at(from, "{{template", name)).await;
        let found = ops::lsp::lsp_goto(&self.host, WINDOW, doc, pos, GotoKind::Definition).await;
        let found = found.map(|l| l.into_iter().map(|l| l.path).collect::<Vec<_>>());
        self.files(found.unwrap_or_default())
    }

    async fn defined_in(&self, from: &'static str, name: &'static str, to: &str) {
        self.retry("template definition", self.warm_up, || async {
            let found = self.template_definition(from, name).await;
            if found.contains(to) { Ok(()) } else { Err(found) }
        })
        .await;
    }

    /// gopls is up and has analysed the project: Go to definition in Go code answers.
    async fn gopls_is_ready(&self) {
        let call = at("cmd/server/main.go", "s := store.New()", "New");
        self.definition(call, at("internal/store/store.go", "func New() *Store", "New")).await;
    }
}

async fn go_templates(first: &str, user: Option<serde_json::Value>) -> Smoke {
    let smoke = Smoke::start("go", &GO_TEMPLATES).await;
    if let Some(value) = user {
        let scope = ide_workspace::settings::SettingsScope::Global;
        let key = "languageServers.gopls".to_owned();
        ops::project::settings_set(&smoke.host, WINDOW, scope, key, value.to_string()).unwrap();
    }
    smoke.doc(first).await;
    smoke
}

/// Named templates of unopened files are found, whichever language opened gopls first.
async fn go_templates_find_named_templates_in_unopened_files() {
    for first in ["web/page.gotmpl", "cmd/server/main.go", "go.mod"] {
        let smoke = go_templates(first, None).await;
        smoke.defined_in("web/page.gotmpl", "row", "web/rows.gotmpl").await;
        smoke.defined_in("web/card.tmpl", "badge", "web/badges.tmpl").await;
        smoke.references(at("web/rows.gotmpl", "define", "row"), &["web/page.gotmpl"]).await;
        smoke.doc("web/broken.gotmpl").await;
        smoke.diagnostic("web/broken.gotmpl", "").await;
        smoke.defined_in("web/page.gotmpl", "row", "web/rows.gotmpl").await;
    }
}

/// A Helm chart's templates belong to helm-ls: gopls neither reports them nor offers them.
async fn go_templates_leave_out_helm_charts() {
    let smoke = go_templates("web/page.gotmpl", None).await;
    smoke.defined_in("web/page.gotmpl", "row", "web/rows.gotmpl").await;
    smoke.doc("web/broken.gotmpl").await;
    smoke.diagnostic("web/broken.gotmpl", "").await;
    assert_eq!(
        smoke.template_definition("web/page.gotmpl", "row").await,
        BTreeSet::from(["web/rows.gotmpl".to_owned()])
    );
    let (doc, pos) = smoke.locate(at("web/rows.gotmpl", "define", "row")).await;
    let found = ops::lsp::lsp_references(
        &smoke.host,
        WINDOW,
        RequestId(1),
        doc,
        pos,
        true,
        true,
        false,
        ops::Channel::new(|_| {}),
    )
    .await
    .unwrap();
    let files = smoke.files(found.locations.iter().map(|l| l.path.clone()));
    assert!(files.iter().all(|f| !f.starts_with("chart/")), "references in the chart: {files:?}");
    let events = smoke.events.lock().unwrap();
    let reported: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            IdeEvent::Diagnostics { path, items, .. } if !items.is_empty() => Some(smoke.files([&**path])),
            _ => None,
        })
        .flatten()
        .filter(|f| f.starts_with("chart/"))
        .collect();
    assert!(reported.is_empty(), "diagnostics for chart files: {reported:?}");
}

/// A user's `templateExtensions` replaces the defaults.
async fn go_templates_follow_the_users_extensions() {
    let custom = serde_json::json!({"initializationOptions": {"templateExtensions": ["tpl2"]}});
    let smoke = go_templates("web/tags.gotmpl", Some(custom)).await;
    smoke.defined_in("web/tags.gotmpl", "tag", "web/tag.tpl2").await;
    assert!(smoke.template_definition("web/card.tmpl", "badge").await.is_empty());
}

/// An explicit empty list turns the discovery off.
async fn go_templates_stay_unfound_when_the_user_turns_them_off() {
    let off = serde_json::json!({"initializationOptions": {"templateExtensions": []}});
    let smoke = go_templates("web/page.gotmpl", Some(off)).await;
    smoke.gopls_is_ready().await;
    assert!(smoke.template_definition("web/page.gotmpl", "row").await.is_empty());
}

const SWIFT: Checks = Checks {
    fixture: "swiftpm-app",
    files: &[],
    // sourcekit-lsp builds the package's index in the background before cross-module answers.
    warm_up: Duration::from_secs(300),
    definition: (
        at("Sources/Checkout/main.swift", "receipt.add(price: price)", "add"),
        at("Sources/Tally/Receipt.swift", "public mutating func add", "add"),
    ),
    references: (
        at("Sources/Tally/Tally.swift", "public func total", "total"),
        &["Sources/Tally/Tally.swift", "Sources/Tally/Receipt.swift", "Tests/TallyTests/TallyXCTests.swift"],
    ),
    hover: (at("Sources/Checkout/main.swift", "var receipt = Receipt()", "Receipt"), "A list of prices"),
    completion: (typed("Sources/Checkout/main.swift", "let sum = receipt.sum", "receipt."), "prices"),
    quick_fix: QuickFix {
        typed: typed("Sources/Tally/Receipt.swift", "prices.append(price)", "        var doubled = price * 2"),
        diagnostic: "never used",
        fix: Some(("Replace", "        _ = price * 2")),
    },
    intention: None,
    format: (
        typed("Sources/Tally/Receipt.swift", "prices.append(price)", "        let  twice=price*2"),
        "        let twice = price * 2",
    ),
    indent: Indent::Spaces(4),
    rename: Some((
        at("Sources/Tally/Receipt.swift", "public mutating func add", "add"),
        "append",
        &["Sources/Tally/Receipt.swift", "Sources/Checkout/main.swift"],
    )),
    // sourcekit-lsp 6.2 has no signature help.
    signature: None,
    outline: ("Sources/Tally/Receipt.swift", &["Receipt", "prices", "sum"]),
    // sourcekit-lsp has no auto-import, Optimize Imports or file-move edits.
    auto_import: None,
    organize_imports: None,
    file_move: None,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs a Swift toolchain (sourcekit-lsp, swift)"]
async fn swift() {
    for tool in ["sourcekit-lsp", "swift"] {
        assert!(
            ide_core::tool_path::find_command(tool, &ide_core::tool_path::search_path(), Path::new("/")).is_some(),
            "swift: `{tool}` is not on PATH; install a Swift toolchain (https://www.swift.org/install)"
        );
    }
    smoke("swift", SWIFT).await;
}

const JAVA: Checks = Checks {
    fixture: "java-app",
    files: &[],
    warm_up: Duration::from_secs(300),
    definition: (
        at("src/main/java/com/example/orders/App.java", "book.place(\"alice\", \"Mechanical", "place"),
        at("src/main/java/com/example/orders/OrderBook.java", "public Order place(", "place"),
    ),
    references: (
        at("src/main/java/com/example/orders/OrderBook.java", "public Order place(", "place"),
        &["src/main/java/com/example/orders/App.java", "src/test/java/com/example/orders/OrderBookTest.java"],
    ),
    hover: (
        at("src/main/java/com/example/orders/App.java", "long revenue = book.revenueCents()", "revenueCents"),
        "long com.example.orders.OrderBook.revenueCents()",
    ),
    completion: (
        typed("src/main/java/com/example/orders/App.java", "long revenue = book.revenueCents();", "        book."),
        "largest",
    ),
    quick_fix: QuickFix {
        typed: typed(
            "src/main/java/com/example/orders/App.java",
            "long revenue = book.revenueCents();",
            "        List<Order> all = book.byCustomer(\"alice\");",
        ),
        diagnostic: "List cannot be resolved to a type",
        fix: Some(("Import 'List' (java.util)", "import java.util.List;")),
    },
    intention: Some((
        at("src/main/java/com/example/orders/App.java", "long revenue = book.revenueCents();", "book.revenueCents()"),
        "Extract to local variable",
    )),
    format: (
        typed(
            "src/main/java/com/example/orders/App.java",
            "long revenue = book.revenueCents();",
            "        long  doubled=revenue*2;",
        ),
        "        long doubled = revenue * 2;",
    ),
    indent: Indent::Spaces(4),
    rename: Some((
        at("src/main/java/com/example/orders/OrderBook.java", "public Order place(", "place"),
        "submit",
        &["src/main/java/com/example/orders/App.java", "src/main/java/com/example/orders/OrderBook.java"],
    )),
    signature: Some((
        typed(
            "src/main/java/com/example/orders/App.java",
            "long revenue = book.revenueCents();",
            "        book.place(",
        ),
        "customer",
    )),
    outline: (
        "src/main/java/com/example/orders/OrderBook.java",
        &["OrderBook", "place(String, String, int, long)", "revenueCents()"],
    ),
    auto_import: Some(AutoImport {
        typed: typed(
            "src/main/java/com/example/orders/App.java",
            "long revenue = book.revenueCents();",
            "        ArrayLis",
        ),
        label: "ArrayList",
        result: "import java.util.ArrayList;",
    }),
    organize_imports: Some((
        typed("src/main/java/com/example/orders/OrderBook.java", "import java.util.Optional;", "import java.util.Map;"),
        Imports::Removed,
    )),
    file_move: Some((
        "src/main/java/com/example/orders/OrderBook.java",
        "src/main/java/com/example/orders/Ledger.java",
        "src/main/java/com/example/orders/App.java",
        "Ledger book",
    )),
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs jdtls and JDK 21"]
async fn java() {
    smoke("java", JAVA).await;
}

const KOTLIN: Checks = Checks {
    fixture: "kotlin-gradle",
    files: &[(
        "src/main/kotlin/com/example/library/Describe.kt",
        "package com.example.library\n\nfun describe(isbn: String, copies: Int, note: String = \"\"): String = \"$isbn x$copies $note\"\n",
    )],
    warm_up: Duration::from_secs(420),
    definition: (
        at("src/main/kotlin/com/example/library/App.kt", "val library = Library()", "Library"),
        at("src/main/kotlin/com/example/library/Library.kt", "class Library(", "Library"),
    ),
    references: (
        at("src/main/kotlin/com/example/library/Library.kt", "fun search(query: String)", "search"),
        &["src/main/kotlin/com/example/library/App.kt", "src/main/kotlin/com/example/library/Library.kt"],
    ),
    hover: (
        at("src/main/kotlin/com/example/library/App.kt", "library.search(\"java\")", "search"),
        "fun search(query: String): List<Book>",
    ),
    completion: (
        typed("src/main/kotlin/com/example/library/App.kt", "val library = Library()", "    library."),
        "lend",
    ),
    quick_fix: QuickFix {
        typed: typed(
            "src/main/kotlin/com/example/library/App.kt",
            "val library = Library()",
            "    val stamp = LocalDateTime.now()",
        ),
        diagnostic: "Unresolved reference",
        fix: Some(("Import", "import java.time.LocalDateTime")),
    },
    intention: Some((
        at("src/main/kotlin/com/example/library/Library.kt", "fun giveBack(isbn: String): Boolean", "giveBack"),
        "block body",
    )),
    format: (
        typed("src/main/kotlin/com/example/library/App.kt", "val library = Library()", "    val  pair=listOf(1,2)"),
        "    val pair = listOf(1, 2)",
    ),
    indent: Indent::Spaces(4),
    rename: Some((
        at("src/main/kotlin/com/example/library/Library.kt", "fun search(query: String)", "search"),
        "find",
        &["src/main/kotlin/com/example/library/App.kt", "src/main/kotlin/com/example/library/Library.kt"],
    )),
    signature: Some((
        typed("src/main/kotlin/com/example/library/App.kt", "val library = Library()", "    library.lend("),
        "isbn",
    )),
    outline: ("src/main/kotlin/com/example/library/Library.kt", &["Library", "lend", "search"]),
    auto_import: Some(AutoImport {
        typed: typed(
            "src/main/kotlin/com/example/library/App.kt",
            "val library = Library()",
            "    val stamp = LocalDateTi",
        ),
        label: "LocalDateTime",
        result: "import java.time.LocalDateTime",
    }),
    organize_imports: Some((
        typed("src/main/kotlin/com/example/library/App.kt", "import java.time.LocalDate", "import java.util.UUID"),
        Imports::Removed,
    )),
    // kotlin-lsp has no `workspace/willRenameFiles`.
    file_move: None,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs kotlin-lsp, a JDK and Gradle"]
async fn kotlin() {
    let smoke = Smoke::start("kotlin", &KOTLIN).await;
    smoke.kotlin_fill().await;
    smoke.run(&KOTLIN).await;
}

const PHP: Checks = Checks {
    fixture: "php-app",
    files: &[],
    warm_up: Duration::from_secs(60),
    definition: (
        at("bin/quote.php", "$customs = new ThresholdCustoms", "ThresholdCustoms"),
        at("src/Shipping/ThresholdCustoms.php", "final class ThresholdCustoms", "ThresholdCustoms"),
    ),
    references: (
        at("src/Shipping/Parcel.php", "public function billableGrams", "billableGrams"),
        &["bin/quote.php", "src/Shipping/Parcel.php", "src/Shipping/Shipment.php", "src/Shipping/Tariff.php"],
    ),
    hover: (
        at("bin/quote.php", "$parcel->billableGrams($shipment->route)", "billableGrams"),
        "public function billableGrams(Route $route): int",
    ),
    completion: (typed("bin/quote.php", "$freightCents += $cents;", "        $parcel->"), "billableGrams"),
    // Intelephense declares no code actions and no rename without a licence key.
    quick_fix: QuickFix {
        typed: typed("bin/quote.php", "$freightCents += $cents;", "        $tariff->weigh($parcel);"),
        diagnostic: "Undefined method 'weigh'",
        fix: None,
    },
    intention: None,
    format: (
        typed("bin/quote.php", "$freightCents += $cents;", "        $pair=[1,2 ,3];"),
        "        $pair = [1, 2, 3];",
    ),
    indent: Indent::Spaces(4),
    rename: None,
    signature: Some((typed("bin/quote.php", "$freightCents += $cents;", "        $tariff->freightCents("), "parcel")),
    outline: ("src/Shipping/Shipment.php", &["Shipment", "add", "heaviest", "byStore"]),
    auto_import: Some(AutoImport {
        typed: typed("bin/quote.php", "$freightCents += $cents;", "        $status = ParcelSta"),
        label: "ParcelStatus",
        result: "use App\\Shipping\\ParcelStatus;",
    }),
    organize_imports: None,
    // Intelephense has no `workspace/willRenameFiles`.
    file_move: None,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs intelephense"]
async fn php() {
    smoke("php", PHP).await;
}

const RUBY: Checks = Checks {
    fixture: "ruby-app",
    files: &[],
    warm_up: Duration::from_secs(90),
    definition: (
        at("bin/shelf", "library = Shelf::Library.new", "Library"),
        at("lib/shelf/library.rb", "class Library", "Library"),
    ),
    references: (
        at("lib/shelf/library.rb", "def by_author", "by_author"),
        &["lib/shelf/library.rb", "test/library_test.rb"],
    ),
    hover: (
        at("bin/shelf", "library = Shelf::Library.new", "Library"),
        "The books, kept in the order they were added.",
    ),
    completion: (typed("bin/shelf", "# Set a breakpoint here", "book = Shelf::Bo"), "Shelf::Book"),
    // RuboCop's offenses come through ruby-lsp, each with an Autocorrect quick fix.
    quick_fix: QuickFix {
        typed: typed("bin/shelf", "# Set a breakpoint here", "puts 'hello'"),
        diagnostic: "Style/StringLiterals",
        fix: Some(("Autocorrect Style/StringLiterals", "puts \"hello\"")),
    },
    intention: Some((
        at("lib/shelf/library.rb", "select { |book| book.classic?(today) }", "today"),
        "Refactor: Extract Variable",
    )),
    format: (typed("bin/shelf", "# Set a breakpoint here", "spaced=[1,2 ,3]"), "spaced = [1, 2, 3]"),
    indent: Indent::Spaces(2),
    rename: Some((
        at("lib/shelf/book.rb", "class Book", "Book"),
        "Volume",
        &["lib/shelf/book.rb", "lib/shelf/library.rb", "spec/book_spec.rb"],
    )),
    signature: Some((typed("bin/shelf", "# Set a breakpoint here", "library.add("), "title")),
    outline: ("lib/shelf/library.rb", &["Shelf", "Library", "add", "by_author", "classics"]),
    // Ruby has no imports: `require` loads files, and constants resolve at run time.
    auto_import: None,
    organize_imports: None,
    // ruby-lsp has no `workspace/willRenameFiles`.
    file_move: None,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs ruby-lsp and rubocop"]
async fn ruby() {
    smoke("ruby", RUBY).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs jdtls, JDK 21 and Maven"]
async fn java_overlapping_windows() {
    const CHILD: &str = "child";
    let smoke = Smoke::open("java", "java-multimodule", &[], Duration::from_secs(300));
    let core = smoke.root.join("core");
    let file = core.join("src/main/java/com/example/core/Greeter.java");
    let class = core.join("target/classes/com/example/core/Greeter.class");
    let cancel = ide_core::CancellationToken::new();
    ops::doc::doc_open(&smoke.host, WINDOW, file.clone()).await.unwrap();
    let parent = smoke.host.project(WINDOW).unwrap();
    parent.lsp.wait_jdtls_imported(&file, tokio::time::Instant::now() + smoke.warm_up, &cancel).await.unwrap();
    assert_eq!(
        ops::java::java_build_workspace(&smoke.host, WINDOW, core.clone(), None).await.unwrap(),
        ide_lsp::jdtls::JavaBuildStatus::Succeeded
    );
    let written = std::fs::metadata(&class).unwrap().modified().unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;

    smoke.host.trust.decide(&core, true, false).unwrap();
    smoke.host.open_project(CHILD, &core).unwrap();
    ops::doc::doc_open(&smoke.host, CHILD, file.clone()).await.unwrap();
    let child = smoke.host.project(CHILD).unwrap();
    child.lsp.wait_jdtls_imported(&file, tokio::time::Instant::now() + smoke.warm_up, &cancel).await.unwrap();
    child.lsp.java_classpath(&core, false, &cancel).await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        std::fs::metadata(&class).unwrap().modified().unwrap(),
        written,
        "the child window rebuilt the same output"
    );
    eprintln!("Maven parent and child windows imported; no second automatic write to Greeter.class");

    let (a, b) = tokio::join!(
        ops::java::java_build_workspace(&smoke.host, WINDOW, core.clone(), None),
        ops::java::java_build_workspace(&smoke.host, CHILD, core.clone(), None),
    );
    assert_eq!(a.unwrap(), ide_lsp::jdtls::JavaBuildStatus::Succeeded);
    assert_eq!(b.unwrap(), ide_lsp::jdtls::JavaBuildStatus::Succeeded);
    eprintln!("both explicit builds succeeded without competing automatic writers");
    smoke.host.close_project(CHILD);
}

const C: Checks = Checks {
    fixture: "c-app",
    files: &[],
    warm_up: Duration::from_secs(60),
    definition: (
        at("src/main.c", "hashes[i] = hash(1469598103934665603ULL", "hash"),
        at("src/main.c", "static uint64_t hash(uint64_t h", "hash"),
    ),
    references: (at("src/main.c", "static uint64_t mix(", "mix"), &["src/main.c"]),
    hover: (at("src/main.c", "h = mix(h,", "mix"), "static uint64_t mix(uint64_t h, unsigned char byte)"),
    completion: (typed("src/main.c", "uint64_t value = hashes[0];", "    value = mi"), "mix"),
    quick_fix: QuickFix {
        // clang's own fix-it, as clangd publishes it.
        typed: typed("src/main.c", "uint64_t value = hashes[0];", "    value = value + 1"),
        diagnostic: "Expected ';' after expression",
        fix: Some(("insert ';'", "value = value + 1;")),
    },
    intention: Some((
        // Not a whole initializer or right-hand side: clangd offers no extraction there.
        at("src/main.c", "int environment_ok = getenv(\"PATH\")", "getenv(\"PATH\") != NULL"),
        "Extract subexpression to variable",
    )),
    // c-app has no `.clang-format`: clangd falls back to LLVM style, two-space indents.
    format: (typed("src/main.c", "uint64_t value = hashes[0];", "    value  =value+1;"), "  value = value + 1;"),
    indent: Indent::Spaces(4),
    rename: Some((at("src/main.c", "static uint64_t mix(", "mix"), "mix_byte", &["src/main.c"])),
    signature: Some((typed("src/main.c", "uint64_t value = hashes[0];", "    hash("), "const char *s")),
    outline: ("src/main.c", &["mix", "hash", "main"]),
    // The app starts clangd with `--header-insertion=never`: completion adds no `#include`.
    auto_import: None,
    organize_imports: None,
    file_move: None,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs clangd"]
async fn c() {
    smoke("c", C).await;
}

const CPP: Checks = Checks {
    fixture: "cpp-cmake",
    // The flags CMake's `compile_commands.json` would give, without configuring the project.
    files: &[("compile_flags.txt", "-std=c++17\n-Iinclude\n")],
    warm_up: Duration::from_secs(90),
    definition: (
        at("src/main.cpp", "double length = square.perimeter();", "perimeter"),
        at("src/shapes.cpp", "double Polygon::perimeter() const", "perimeter"),
    ),
    references: (
        at("include/shapes/shapes.h", "void add(Point point);", "add"),
        &["include/shapes/shapes.h", "src/main.cpp", "src/shapes.cpp"],
    ),
    hover: (at("src/main.cpp", "double length = square.perimeter();", "perimeter"), "double perimeter() const"),
    completion: (typed("src/main.cpp", "double length = square.perimeter();", "    square."), "size"),
    quick_fix: QuickFix {
        // clang's typo correction, as clangd publishes it.
        typed: typed("src/main.cpp", "double length = square.perimeter();", "    double other = lenght;"),
        diagnostic: "Use of undeclared identifier 'lenght'",
        fix: Some(("change 'lenght' to 'length'", "double other = length;")),
    },
    intention: Some((
        // Not a whole initializer or right-hand side: clangd offers no extraction there.
        at("src/shapes.cpp", "return std::hypot(a.x - b.x", "a.x - b.x"),
        "Extract subexpression to variable",
    )),
    format: (
        typed("src/main.cpp", "double length = square.perimeter();", "    double  doubled=length*2;"),
        "    double doubled = length * 2;",
    ),
    indent: Indent::Spaces(4),
    rename: Some((
        at("include/shapes/shapes.h", "double perimeter() const;", "perimeter"),
        "circumference",
        &["include/shapes/shapes.h", "src/main.cpp", "src/shapes.cpp"],
    )),
    signature: Some((typed("src/main.cpp", "double length = square.perimeter();", "    shapes::distance("), "Point a")),
    outline: ("include/shapes/shapes.h", &["shapes", "Point", "Polygon", "add", "perimeter"]),
    auto_import: None,
    organize_imports: None,
    // clangd does not update `#include`s when a file moves.
    file_move: None,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "language smoke: needs clangd"]
async fn cpp() {
    smoke("cpp", CPP).await;
}
