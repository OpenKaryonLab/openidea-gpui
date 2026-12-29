//! `Cargo.toml` newer-version hints, as the web's `cargoCheck` (features/dependencies): an info problem on
//! each dependency whose requirement leaves out the latest release, and its "Update to X" quick fix. The host
//! asks the crates.io index, and asks nothing when only the configured registries may be used.

use crate::editor::DocView;
use crate::lsp::{Provider, Slot};
use gpui_kit::component::input::EditorState;
use gpui_kit::*;
use ide_core::{Diagnostic, Pos, Severity};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

/// The producer of the problems, as the web's inspection names it.
pub const PRODUCER: &str = "dependency-versions";
/// How long the text rests before it is checked.
const DELAY: Duration = Duration::from_millis(500);
/// The first wait before a failed check is asked again; each later one waits twice as long.
const RETRY: Duration = Duration::from_secs(30);
/// Larger manifests are not compared on every frame.
const MAX_LEN: usize = 256 * 1024;

/// An outdated requirement: UTF-16 offsets of the string's contents, the latest version and the requirement
/// that allows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outdated {
    pub package: String,
    pub requirement: String,
    pub from: u32,
    pub to: u32,
    pub latest: String,
    pub replacement: String,
    /// The requirement as the checked text writes it (escapes and all), which the fix replaces.
    pub source: String,
}

/// The answer for one text of the manifest.
#[derive(Default)]
pub struct Checked {
    pub text: String,
    pub items: Vec<Outdated>,
}

pub fn is_manifest(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "Cargo.toml")
}

/// The position of the UTF-16 offset `units` in `text`.
pub fn pos_of(text: &str, units: u32) -> Pos {
    let (mut line, mut col, mut seen) = (0, 0, 0);
    for c in text.chars() {
        if seen >= units {
            break;
        }
        let n = c.len_utf16() as u32;
        seen += n;
        if c == '\n' {
            line += 1;
            col = 0;
        } else {
            col += n;
        }
    }
    Pos::new(line, col)
}

/// The UTF-16 length of the first `bytes` of `text`.
pub fn units(text: &str, bytes: usize) -> u32 {
    text[..text.floor_char_boundary(bytes)].encode_utf16().count() as u32
}

/// The byte offset of UTF-16 offset `at` of `text`.
pub fn bytes(text: &str, at: u32) -> usize {
    let mut seen = 0;
    let found = text.char_indices().find(|(_, c)| {
        let here = seen;
        seen += c.len_utf16() as u32;
        here >= at
    });
    found.map_or(text.len(), |(i, _)| i)
}

pub fn diagnostics(text: &str, items: &[Outdated]) -> Vec<Diagnostic> {
    items
        .iter()
        .map(|o| Diagnostic {
            range: ide_core::Range::new(pos_of(text, o.from), pos_of(text, o.to)),
            severity: Severity::Info,
            message: format!("A newer version is available: {}", o.latest),
            source: Some("Cargo".into()),
            code: None,
            unnecessary: false,
            deprecated: false,
            server: Some(PRODUCER.into()),
        })
        .collect()
}

/// The requirements a selection (UTF-16 offsets) touches, one fix each.
pub fn fixes(items: &[Outdated], from: u32, to: u32) -> Vec<Outdated> {
    items.iter().filter(|o| from <= o.to && to >= o.from).cloned().collect()
}

pub fn title(o: &Outdated) -> String {
    format!("Update to {}", o.replacement)
}

/// The fixes for the byte range `range` of the editor's text, when its last check still holds.
pub fn fixes_at(provider: &Provider, text: &str, range: std::ops::Range<usize>) -> Vec<Outdated> {
    let checked = provider.outdated.borrow();
    if checked.items.is_empty() || checked.text != text {
        return Vec::new();
    }
    fixes(&checked.items, units(text, range.start), units(text, range.end))
}

/// The text between the UTF-16 offsets `from` and `to`.
fn between(text: &str, from: u32, to: u32) -> Option<&str> {
    let byte = |units: u32| {
        let mut seen = 0;
        text.char_indices()
            .find(|(_, c)| {
                let at = seen >= units;
                seen += c.len_utf16() as u32;
                at
            })
            .map_or(text.len(), |(i, _)| i)
    };
    text.get(byte(from)..byte(to))
}

/// `items` with the requirements as `text`, the checked text, writes them.
fn with_source(text: &str, items: Vec<Outdated>) -> Vec<Outdated> {
    items
        .into_iter()
        .map(|o| Outdated { source: between(text, o.from, o.to).unwrap_or_default().to_owned(), ..o })
        .collect()
}

/// Whether `text` still holds the requirement `fix` was made for.
fn holds(text: &str, fix: &Outdated) -> bool {
    between(text, fix.from, fix.to) == Some(fix.source.as_str())
}

/// Replaces the requirement with the fix's, when it is still what was checked.
pub fn apply(fix: &Outdated, state: &Entity<EditorState>, window: &mut Window, cx: &mut App) {
    state.update(cx, |s, cx| {
        if !holds(&s.text().to_string(), fix) {
            return;
        }
        s.replace_text_in_range(Some(fix.from as usize..fix.to as usize), &fix.replacement, window, cx);
    });
}

/// The check of one `Cargo.toml` tab: 500 ms after it opens or changes, while it stays the same.
#[derive(Default)]
pub struct Check {
    seen: Option<String>,
    slot: Slot,
    task: Option<Task<()>>,
    /// The last check of this text gave up after its retries.
    failed: Rc<std::cell::Cell<bool>>,
}

impl Check {
    /// The project's trust changed: a check that gave up runs again at the next render, whatever the text.
    pub fn again_if_failed(&mut self) -> bool {
        let failed = self.failed.replace(false);
        if failed {
            self.seen = None;
        }
        failed
    }

    /// Called from the tab's render.
    pub fn tick(
        &mut self,
        path: &Path,
        provider: &Rc<Provider>,
        state: &Entity<EditorState>,
        cx: &mut Context<DocView>,
    ) {
        let rope = state.read(cx).text();
        if rope.len() > MAX_LEN {
            return;
        }
        if self.seen.as_ref().is_some_and(|seen| seen.len() == rope.len() && *rope == *seen) {
            return;
        }
        let text = rope.to_string();
        self.seen = Some(text.clone());
        self.failed.set(false);
        let failed = self.failed.clone();
        let stale = !std::mem::take(&mut *provider.outdated.borrow_mut()).items.is_empty();
        let (provider, slot, state, path) = (provider.clone(), self.slot.clone(), state.clone(), path.to_path_buf());
        let intel = provider.intel().clone();
        self.task = Some(cx.spawn(async move |_, cx| {
            if stale {
                cx.update(|cx| intel.update(cx, |i, cx| i.publish(path.clone(), PRODUCER, Vec::new(), cx)));
            }
            cx.background_executor().timer(DELAY).await;
            // Offline registries and cancelled checks never interrupt editing; a failed check is asked again a few
            // times while the text stays the same (a new text starts a new check).
            let mut retry = RETRY;
            let pipfile = path.file_name().is_some_and(|name| name == "Pipfile");
            let items = loop {
                let ask = cx.update(|cx| {
                    provider.ask(&slot, text.len(), cx, move |host, w, id, doc| async move {
                        let found = ide_host::ops::dependencies::dependency_versions(&host, &w, doc, None, id).await?;
                        Ok(outdated(found, pipfile))
                    })
                });
                match ask.await {
                    Ok(items) => break items,
                    Err(_) if retry < RETRY * 8 => {
                        cx.background_executor().timer(retry).await;
                        retry *= 2;
                    }
                    Err(_) => return failed.set(true),
                }
            };
            cx.update(|cx| {
                if *state.read(cx).text() != text {
                    return;
                }
                let items = with_source(&text, items);
                let mut found = diagnostics(&text, &items);
                if path.file_name().is_some_and(|name| name == "Pipfile") {
                    for diagnostic in &mut found {
                        diagnostic.source = Some("PyPI".into());
                    }
                }
                *provider.outdated.borrow_mut() = Checked { text, items };
                intel.update(cx, |i, cx| i.publish(path, PRODUCER, found, cx));
            });
        }));
    }
}

/// A full `X.Y.Z` (or `^X.Y.Z`) requirement below the latest release, which it may already allow: the latest
/// release and the requirement that names it, as RustRover offers them. `versions` come newest first.
pub fn behind(requirement: &str, versions: &[String]) -> Option<(String, String)> {
    let triple = |v: &str| -> Option<[u64; 3]> {
        let parts: Vec<u64> = v.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
        <[u64; 3]>::try_from(parts).ok()
    };
    let caret = requirement.trim().strip_prefix('^').unwrap_or(requirement.trim());
    let wanted = triple(caret)?;
    let latest = versions.iter().find(|v| triple(v).is_some())?;
    (triple(latest)? > wanted).then(|| (latest.clone(), requirement.replacen(caret, latest, 1)))
}

fn outdated(found: Vec<ide_workspace::dependencies::DependencyVersions>, pipfile: bool) -> Vec<Outdated> {
    found
        .into_iter()
        .filter_map(|d| {
            let (latest, replacement) = match d.update {
                Some(update) => (update.latest, update.replacement),
                None if pipfile => return None,
                None => behind(&d.dependency.requirement, &d.versions)?,
            };
            Some(Outdated {
                package: d.dependency.package,
                requirement: d.dependency.requirement,
                from: d.dependency.from,
                to: d.dependency.to,
                latest,
                replacement,
                source: String::new(),
            })
        })
        .collect()
}

/// Completion items of a `Cargo.toml` as the editor lists them, in the host's order.
pub fn completion_list(found: ide_workspace::dependencies::CargoCompletion) -> ide_lsp::types::CompletionList {
    let items = found
        .items
        .into_iter()
        .enumerate()
        .map(|(n, item)| ide_lsp::types::CompletionItem {
            label: item.label.clone(),
            label_detail: None,
            label_description: item.detail.clone(),
            detail: item.detail,
            kind: Some(ide_lsp::types::CompletionKind::Value),
            documentation: None,
            sort_text: Some(format!("{n:04}")),
            filter_text: Some(item.label),
            preselect: false,
            deprecated: false,
            insert_text: item.insert,
            is_snippet: false,
            replace_range: Some(found.range),
            replace_range_tab: Some(found.range),
            additional_edits: Vec::new(),
            commit_characters: Vec::new(),
            command: None,
            data: None,
            server: ide_core::ServerId(0),
            distance: None,
        })
        .collect();
    ide_lsp::types::CompletionList { is_incomplete: true, items }
}

/// Version completion in a `package.json` (web `versionCompletions`): the registry's versions of the dependency whose
/// requirement holds the caret (`offset`, UTF-16), newest first, those that start with what was typed after the range
/// operator; the operator (`^`, `~`, `>=`) stays in front of the chosen version.
pub fn version_list(
    text: &str,
    offset: u32,
    item: &ide_workspace::dependencies::DependencyVersions,
) -> ide_lsp::types::CompletionList {
    version_list_for(text, offset, item, false)
}

pub fn pipfile_list(
    text: &str,
    offset: u32,
    item: &ide_workspace::dependencies::DependencyVersions,
) -> ide_lsp::types::CompletionList {
    version_list_for(text, offset, item, true)
}

fn version_list_for(
    text: &str,
    offset: u32,
    item: &ide_workspace::dependencies::DependencyVersions,
    pipfile: bool,
) -> ide_lsp::types::CompletionList {
    let d = &item.dependency;
    let utf16: Vec<u16> = text.encode_utf16().collect();
    let typed =
        String::from_utf16_lossy(&utf16[(d.from as usize).min(utf16.len())..(offset as usize).min(utf16.len())]);
    let operator = typed.len()
        - typed.trim_start_matches(|c: char| c.is_whitespace() || "^~<>=".contains(c) || (pipfile && c == '!')).len();
    let (prefix, filter) = typed.split_at(operator);
    let prefix = if pipfile && prefix.trim().is_empty() { "==" } else { prefix };
    let filter = if pipfile && filter == "*" { "" } else { filter };
    let range = ide_core::Range::new(pos_of(text, d.from), pos_of(text, d.to));
    let items = item
        .versions
        .iter()
        .filter(|v| v.starts_with(filter))
        .enumerate()
        .map(|(n, version)| ide_lsp::types::CompletionItem {
            label: version.clone(),
            label_detail: None,
            label_description: Some(d.package.clone()),
            detail: Some(d.package.clone()),
            kind: Some(ide_lsp::types::CompletionKind::Value),
            documentation: None,
            sort_text: Some(format!("{n:04}")),
            filter_text: Some(format!("{prefix}{version}")),
            preselect: false,
            deprecated: false,
            insert_text: format!("{prefix}{version}"),
            is_snippet: false,
            replace_range: Some(range),
            replace_range_tab: Some(range),
            additional_edits: Vec::new(),
            commit_characters: Vec::new(),
            command: None,
            data: None,
            server: ide_core::ServerId(0),
            distance: None,
        })
        .collect();
    ide_lsp::types::CompletionList { is_incomplete: true, items }
}

#[cfg(test)]
mod tests {
    #[test]
    fn pipfile_completion_replaces_only_the_specifier() {
        for (spec, want) in [("*", "==2.1"), (">=2", ">=2.1"), ("!=", "!=2.1")] {
            let text = format!("[dev-packages]\ndemo = '{spec}'");
            let dependency = ide_workspace::dependencies::python::pipfile_versions(&text).pop().unwrap();
            let at = dependency.to;
            let item = ide_workspace::dependencies::DependencyVersions {
                dependency,
                versions: vec!["2.1".into()],
                update: None,
            };
            let list = super::pipfile_list(&text, at, &item);
            assert_eq!(list.items[0].insert_text, want);
            assert_eq!(list.items[0].replace_range.unwrap().start.col, 8);
        }
    }

    #[test]
    fn a_check_that_gave_up_runs_again_when_the_trust_changes() {
        let mut check = super::Check { seen: Some("[dependencies]\n".into()), ..Default::default() };
        assert!(!check.again_if_failed());
        assert!(check.seen.is_some(), "a check that did not fail is not asked again");
        check.failed.set(true);
        assert!(check.again_if_failed());
        assert!(check.seen.is_none(), "the next render checks the same text again");
    }

    use super::{Outdated, behind, diagnostics, fixes, holds, title, units, version_list, with_source};

    #[test]
    fn package_json_versions_complete_after_the_range_operator() {
        let text = "{\n  \"dependencies\": {\n    \"lodash\": \"^4\"\n  }\n}\n";
        let caret = text.find("^4").unwrap() as u32 + 2;
        let dependency = ide_workspace::dependencies::npm::dependency_at(text, caret).unwrap();
        assert_eq!((dependency.package.as_str(), dependency.requirement.as_str()), ("lodash", "^4"));
        // The registry's answer for lodash, newest first, as the host's cache returns it.
        let versions = ["4.17.21", "4.17.20", "3.10.1", "4.0.0"].map(String::from).to_vec();
        let item = ide_workspace::dependencies::DependencyVersions { dependency, versions, update: None };
        let list = version_list(text, caret, &item);
        let shown: Vec<(&str, &str)> = list.items.iter().map(|i| (i.label.as_str(), i.insert_text.as_str())).collect();
        assert_eq!(shown, [("4.17.21", "^4.17.21"), ("4.17.20", "^4.17.20"), ("4.0.0", "^4.0.0")]);
        let range = list.items[0].replace_range.unwrap();
        assert_eq!((range.start.line, range.start.col, range.end.col), (2, 15, 17), "the whole requirement");
        assert_eq!(list.items[0].detail.as_deref(), Some("lodash"));
    }
    use ide_core::{Pos, Severity};

    fn anyhow(text: &str) -> Outdated {
        let from = text.find("1.0.1").unwrap() as u32;
        Outdated {
            package: "anyhow".into(),
            requirement: "1.0.1".into(),
            from,
            to: from + 5,
            latest: "1.0.98".into(),
            replacement: "1.0.98".into(),
            source: "1.0.1".into(),
        }
    }

    #[test]
    fn an_escaped_requirement_is_updated_as_the_text_writes_it() {
        let text = "[dependencies]\ntokio = \"0.\\u0032\"\n";
        let from = units(text, text.find("0.").unwrap());
        let item = Outdated {
            package: "tokio".into(),
            requirement: "0.2".into(),
            from,
            to: from + "0.\\u0032".len() as u32,
            latest: "1.40.0".into(),
            replacement: "1.40.0".into(),
            source: String::new(),
        };
        let checked = with_source(text, vec![item]);
        assert_eq!(checked[0].source, "0.\\u0032");
        assert!(holds(text, &checked[0]));
        assert!(!holds(&text.replace("0.\\u0032", "0.\\u0033"), &checked[0]));
    }

    #[test]
    fn an_outdated_requirement_is_an_info_problem_with_the_latest_version() {
        let text = "[package]\nname = \"é\"\n\n[dependencies]\nanyhow = \"1.0.1\"\n";
        // `é` is one UTF-16 unit but two bytes: offsets are in units.
        let units_at = units(text, text.find("1.0.1").unwrap());
        let item = Outdated { from: units_at, to: units_at + 5, ..anyhow(text) };
        let found = diagnostics(text, std::slice::from_ref(&item));
        assert_eq!(found[0].range, ide_core::Range::new(Pos::new(4, 10), Pos::new(4, 15)));
        assert_eq!(found[0].severity, Severity::Info);
        assert_eq!(found[0].message, "A newer version is available: 1.0.98");
        assert_eq!(title(&item), "Update to 1.0.98");
    }

    #[test]
    fn a_fix_is_offered_where_the_selection_touches_the_requirement() {
        let text = "[dependencies]\nanyhow = \"1.0.1\"\n";
        let item = anyhow(text);
        assert_eq!(fixes(std::slice::from_ref(&item), item.from + 2, item.from + 2).len(), 1);
        assert_eq!(fixes(std::slice::from_ref(&item), item.to, item.to).len(), 1);
        assert!(fixes(std::slice::from_ref(&item), 0, 3).is_empty());
    }

    #[test]
    fn a_full_version_below_the_latest_release_is_behind_even_when_it_allows_it() {
        let versions: Vec<String> = ["2.0.0-rc.1", "1.0.98", "1.0.97", "1.0.1"].map(String::from).into();
        assert_eq!(behind("1.0.1", &versions), Some(("1.0.98".into(), "1.0.98".into())));
        assert_eq!(behind("^1.0.1", &versions), Some(("1.0.98".into(), "^1.0.98".into())));
        assert_eq!(behind("1.0.98", &versions), None);
        // Shorter or ranged requirements are left to the host's rule.
        assert_eq!(behind("1.0", &versions), None);
        assert_eq!(behind(">=1.0.1", &versions), None);
        assert_eq!(behind("~1.0.1", &versions), None);
    }
}
