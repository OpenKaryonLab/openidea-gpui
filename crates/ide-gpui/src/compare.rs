//! A read-only comparison of arbitrary files, or of clipboard text with a live editor selection.
use crate::difftab::{DiffTab, ThreeWay};
use crate::prompt::Level;
use crate::workspace::Workspace;
use gpui_kit::*;
use std::path::{Path, PathBuf};

// ClipboardItem::text also converts file paths. Comparing them as text would enable the action for copied files.
pub(crate) fn clipboard_has_text(cx: &App) -> bool {
    cx.read_from_clipboard().is_some_and(|item| item.entries().iter().any(|e| matches!(e, ClipboardEntry::String(_))))
}

fn clipboard(cx: &App) -> Option<String> {
    let item = cx.read_from_clipboard()?;
    let mut result = None;
    for entry in item.into_entries() {
        if let ClipboardEntry::String(s) = entry {
            result.get_or_insert_with(String::new).push_str(&s.text);
        }
    }
    result
}

/// Decoded as the editor opens it: BOM, UTF-16 and legacy encodings.
fn read_input(path: &Path) -> Result<String, String> {
    let metadata = path.metadata().map_err(|e| format!("Cannot compare {}: {e}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("Not a regular file: {}", path.display()));
    }
    let limit = ide_vfs::LARGE_FILE_THRESHOLD;
    let unfit = || format!("Cannot compare a binary or large file: {}", path.display());
    if metadata.len() > limit {
        return Err(unfit());
    }
    let loaded = ide_vfs::load_text_bounded(path, None, limit as usize)
        .map_err(|e| format!("Cannot compare {}: {}", path.display(), e.message))?;
    if loaded.binary || loaded.text.contains('\0') {
        return Err(unfit());
    }
    Ok(loaded.text)
}

enum Comparison {
    Pair(PathBuf, (String, String), (String, String)),
    Triple(PathBuf, ThreeWay),
}

fn read_files(files: Vec<PathBuf>) -> Result<Comparison, String> {
    let label = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    match files.as_slice() {
        [a, b] => Ok(Comparison::Pair(b.clone(), (read_input(a)?, read_input(b)?), (label(a), label(b)))),
        [a, b, c] => Ok(Comparison::Triple(
            b.clone(),
            ThreeWay::new([label(a), label(b), label(c)], [read_input(a)?, read_input(b)?, read_input(c)?]),
        )),
        _ => Err("Compare Files requires two files or three files in left, original, right order".into()),
    }
}

impl Workspace {
    pub(crate) fn compare_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(other) = clipboard(cx) else { return };
        let Some(doc) = self.active_editor(cx) else { return };
        let view = doc.read(cx);
        let state = view.state.read(cx);
        let sel = state.selected_range();
        let (ours, name) = if sel.is_empty() {
            (state.text().to_string(), "Editor")
        } else {
            (state.text().slice(sel).to_string(), "Selection")
        };
        self.open_texts_diff(view.path.clone(), (other, ours), ("Clipboard".into(), name.into()), cx);
        self.focus_comparison(window, cx);
    }

    /// The clipboard beside what a console printed.
    pub(crate) fn compare_output(
        &mut self,
        output: String,
        selected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(other) = clipboard(cx) else { return };
        let name = if selected { "Selection" } else { "Console" };
        self.open_texts_diff("Console".into(), (other, output), ("Clipboard".into(), name.into()), cx);
        self.focus_comparison(window, cx);
    }

    pub(crate) fn compare_test_values(
        &mut self,
        path: PathBuf,
        values: crate::testcompare::Comparison,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (left, right) = values.labels.unwrap_or(("Expected", "Actual"));
        let name = |label| crate::locale::text(label).to_string();
        self.open_texts_diff(path, (values.expected, values.actual), (name(left), name(right)), cx);
        self.focus_comparison(window, cx);
    }

    fn focus_comparison(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((tab, true)) = self.editors().read(cx).diff_tab() {
            window.focus(&tab.read(cx).focus_handle(cx), cx);
        }
        cx.notify();
    }

    pub(crate) fn choose_comparison(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Compare Files".into()),
        });
        cx.spawn_in(window, async move |this, cx| match chosen.await {
            Ok(Ok(Some(files))) => {
                this.update_in(cx, |w, window, cx| w.compare_files(files, window, cx)).ok();
            }
            Ok(Err(e)) => {
                this.update_in(cx, |w, _, cx| w.notify(Level::Error, format!("Cannot select files: {e}"), cx)).ok();
            }
            _ => {}
        })
        .detach();
    }

    pub fn compare_files(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async move { read_files(files) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(Comparison::Pair(path, sides, names)) => this.open_texts_diff(path, sides, names, cx),
                    Ok(Comparison::Triple(path, three)) => {
                        let git = this.git(cx);
                        let ws = cx.weak_entity();
                        let tab = cx.new(|cx| DiffTab::three_files(git, ws, path, three, cx));
                        this.editors().update(cx, |a, cx| a.open_diff(tab, cx));
                    }
                    Err(error) => return this.notify(Level::Error, error, cx),
                }
                this.focus_comparison(window, cx);
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    #[gpui_kit::test]
    fn paths_are_not_clipboard_text(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("α 🌍\nβ\n".into()));
            assert!(clipboard_has_text(cx));
            assert_eq!(clipboard(cx).as_deref(), Some("α 🌍\nβ\n"));
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(vec![PathBuf::from("file.txt")].into()))],
            });
            assert!(!clipboard_has_text(cx));
            assert_eq!(clipboard(cx), None);
        });
    }

    #[test]
    fn two_files_still_open_and_a_missing_input_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::write(&a, "left").unwrap();
        std::fs::write(&b, "right").unwrap();
        assert!(
            matches!(read_files(vec![a.clone(),b.clone()]),Ok(Comparison::Pair(_, (l,r), _)) if l == "left" && r == "right")
        );
        assert!(matches!(read_files(vec![a,b,dir.path().join("missing")]), Err(e) if e.contains("missing")));
    }

    #[test]
    fn inputs_are_decoded_like_the_editor_and_a_bom_is_no_change() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let text = "Привет, мир\nвторая строка\n";
        let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        // Windows-1251 puts А…я at 0xC0…0xFF.
        let cp1251: Vec<u8> = text
            .repeat(8)
            .chars()
            .map(|c| if c.is_ascii() { c as u8 } else { (0xC0 + c as u32 - 0x410) as u8 })
            .collect();
        let bom = [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat();
        assert_eq!(read_input(&file("utf16.txt", &utf16)).unwrap(), text);
        assert_eq!(read_input(&file("cp1251.txt", &cp1251)).unwrap(), text.repeat(8));
        assert_eq!(
            read_input(&file("bom.txt", &bom)).unwrap(),
            read_input(&file("plain.txt", text.as_bytes())).unwrap()
        );
        assert!(read_input(&file("bin", b"\x00\x01\x02binary")).unwrap_err().contains("binary"));
    }
}
