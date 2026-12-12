//! "Show Repository at Revision": the read only tree of a commit (`git ls-tree`), a file filter over
//! all its files, and the text of the selected file in a read only editor.

use super::Git;
use crate::backend::Backend;
use crate::theme;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops::vcs::commands as vcs;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

/// A directory of the tree ends with `/`.
fn is_dir(path: &str) -> bool {
    path.ends_with('/')
}

fn name(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
}

/// The rows shown: the root's entries, with the children of every expanded directory below it.
pub fn visible(dirs: &HashMap<String, Vec<String>>, expanded: &HashSet<String>) -> Vec<(String, usize)> {
    fn walk(
        dir: &str,
        depth: usize,
        dirs: &HashMap<String, Vec<String>>,
        expanded: &HashSet<String>,
        out: &mut Vec<(String, usize)>,
    ) {
        for child in dirs.get(dir).into_iter().flatten() {
            out.push((child.clone(), depth));
            if is_dir(child) && expanded.contains(child) {
                walk(child, depth + 1, dirs, expanded, out);
            }
        }
    }
    let mut out = Vec::new();
    walk("", 0, dirs, expanded, &mut out);
    out
}

type CachedRows = (String, u64, Rc<Vec<(String, usize)>>);

pub struct RevisionBrowser {
    backend: Backend,
    root: Option<PathBuf>,
    revision: String,
    dirs: HashMap<String, Vec<String>>,
    expanded: HashSet<String>,
    error: Option<String>,
    query: Entity<InputState>,
    all_files: Option<Vec<String>>,
    /// The rows of the last render, kept while the query, the folders and the file list stay as they were.
    shown: std::cell::RefCell<Option<CachedRows>>,
    /// Counts every change of the folders, the expanded set and the file list.
    version: u64,
    searching: Option<Task<()>>,
    selected: Option<String>,
    source: Option<(Entity<EditorState>, String)>,
    serial: u64,
    scroll: UniformListScrollHandle,
    _sub: Subscription,
}

impl RevisionBrowser {
    pub fn new(git: &Entity<Git>, revision: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (backend, root) = {
            let g = git.read(cx);
            (g.backend.clone(), g.key.clone())
        };
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search repository files"));
        let sub = cx.subscribe(&query, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.search(cx);
            }
        });
        let mut this = Self {
            backend,
            root,
            revision,
            dirs: HashMap::new(),
            expanded: HashSet::new(),
            error: None,
            query,
            all_files: None,
            shown: Default::default(),
            version: 0,
            searching: None,
            selected: None,
            source: None,
            serial: 0,
            scroll: UniformListScrollHandle::new(),
            _sub: sub,
        };
        this.load_dir(String::new(), cx);
        this
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn query(&self) -> &Entity<InputState> {
        &self.query
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// The text of the file shown, and the editor that shows it.
    pub fn source(&self) -> Option<(&str, &Entity<EditorState>)> {
        self.source.as_ref().map(|(state, text)| (text.as_str(), state))
    }

    /// The paths shown, with their depth; a search shows the matching files flat.
    pub fn rows(&self, cx: &App) -> Rc<Vec<(String, usize)>> {
        let query = self.query.read(cx).value().trim().to_lowercase();
        if let Some((q, v, rows)) = self.shown.borrow().as_ref()
            && *q == query
            && *v == self.version
        {
            return rows.clone();
        }
        let rows = Rc::new(if query.is_empty() {
            visible(&self.dirs, &self.expanded)
        } else {
            let files = self.all_files.iter().flatten();
            files.filter(|p| p.to_lowercase().contains(&query)).map(|p| (p.clone(), 0)).collect()
        });
        *self.shown.borrow_mut() = Some((query, self.version, rows.clone()));
        rows
    }

    fn load_dir(&mut self, dir: String, cx: &mut Context<Self>) {
        let (revision, arg) = (self.revision.clone(), dir.trim_end_matches('/').to_owned());
        let task = self
            .backend
            .call(cx, move |host, w| async move { vcs::vcs_revision_children(&host, &w, None, revision, arg).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(children) => {
                        this.dirs.insert(dir, children);
                        this.version += 1;
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn toggle(&mut self, path: &str, cx: &mut Context<Self>) {
        if !is_dir(path) {
            return;
        }
        self.version += 1;
        if !self.expanded.remove(path) {
            self.expanded.insert(path.to_owned());
            if !self.dirs.contains_key(path) {
                self.load_dir(path.to_owned(), cx);
            }
        }
        cx.notify();
    }

    /// The first search lists every file of the revision, after a short pause for typing.
    fn search(&mut self, cx: &mut Context<Self>) {
        if self.all_files.is_some() || self.query.read(cx).value().trim().is_empty() {
            cx.notify();
            return;
        }
        let revision = self.revision.clone();
        let task = self
            .backend
            .call(cx, move |host, w| async move { vcs::vcs_revision_files(&host, &w, None, revision).await });
        self.searching = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(files) => {
                        this.all_files = Some(files);
                        this.version += 1;
                    }
                    Err(e) => this.error = Some(e.message),
                }
                this.searching = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Shows the file as it was at the revision, read only. A late answer for another file is dropped.
    pub fn select(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if is_dir(path) {
            return;
        }
        self.selected = Some(path.to_owned());
        self.serial += 1;
        let serial = self.serial;
        let Some(abs) = self.root.as_ref().map(|r| r.join(path)) else { return };
        let (revision, shown) = (self.revision.clone(), abs.clone());
        let language = self.backend.host.languages.detect(&abs, None).0.clone();
        let task = self
            .backend
            .call(cx, move |host, w| async move { vcs::vcs_file_at(&host, &w, shown, Some(revision)).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.serial != serial {
                    return;
                }
                match result {
                    Ok(text) => {
                        let text = text.unwrap_or_default();
                        let state = cx.new(|cx| {
                            EditorState::new(window, cx)
                                .line_number(true)
                                .searchable(false)
                                .language(language)
                                .default_value(text.clone())
                        });
                        state.update(cx, |s, cx| s.set_readonly(true, cx));
                        this.source = Some((state, text));
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

impl Render for RevisionBrowser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let rows = self.rows(cx);
        let count = rows.len();
        let list = uniform_list(
            "revision-rows",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let rows = this.rows(cx);
                range
                    .filter_map(|i| rows.get(i).cloned().map(|row| (i, row)))
                    .map(|(i, (path, depth))| {
                        let dir = is_dir(&path);
                        let open = this.expanded.contains(&path);
                        let on = this.selected.as_deref() == Some(path.as_str());
                        let label = if depth == 0 && !this.query.read(cx).value().trim().is_empty() {
                            path.clone()
                        } else {
                            name(&path).to_owned()
                        };
                        let key = path.clone();
                        div()
                            .id(("revision-row", i))
                            .debug_selector(move || format!("revision-row-{i}"))
                            .h(px(22.))
                            .pl(px(8. + depth as f32 * 14.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .cursor_pointer()
                            .when(on, |d| d.bg(p.selected))
                            .when(!on, |d| d.hover(|d| d.bg(p.hover)))
                            .child(div().w(px(10.)).flex_none().child(if !dir {
                                ""
                            } else if open {
                                "\u{25be}"
                            } else {
                                "\u{25b8}"
                            }))
                            .child(div().truncate().child(label))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if is_dir(&key) { this.toggle(&key, cx) } else { this.select(&key, window, cx) }
                            }))
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0();
        let source = match &self.source {
            Some((state, _)) if self.selected.is_some() => div()
                .size_full()
                .child(
                    div()
                        .h(px(26.))
                        .px_2()
                        .flex()
                        .items_center()
                        .text_color(p.fg_muted)
                        .child(self.selected.clone().unwrap_or_default()),
                )
                .child(
                    div().flex_1().min_h_0().h_full().child(
                        Editor::new(state)
                            .readonly(true)
                            .h(relative(1.))
                            .bordered(false)
                            .text_size(crate::viewopts::code_size())
                            .line_height(crate::viewopts::code_line_height()),
                    ),
                )
                .into_any_element(),
            _ => div()
                .p_2()
                .text_color(p.fg_muted)
                .child("Select a file to view its repository version")
                .into_any_element(),
        };
        div()
            .debug_selector(|| "revision-browser".to_owned())
            .w(px(860.))
            .h(px(520.))
            .flex()
            .flex_col()
            .gap_2()
            .child(Input::new(&self.query))
            .children(self.error.clone().map(|e| div().text_color(cx.theme().danger).child(e)))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(div().w(px(260.)).flex_none().h_full().flex().flex_col().child(list))
                    .child(div().flex_1().min_w_0().h_full().border_l_1().border_color(p.border).child(source)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn only_expanded_directories_show_their_children() {
        let dirs: HashMap<String, Vec<String>> = [
            ("".to_owned(), vec!["src/".to_owned(), "a.txt".to_owned()]),
            ("src/".to_owned(), vec!["src/lib.rs".to_owned(), "src/deep/".to_owned()]),
        ]
        .into();
        let rows = |open: &[&str]| visible(&dirs, &open.iter().map(|s| (*s).to_owned()).collect());
        assert_eq!(rows(&[]), [("src/".to_owned(), 0), ("a.txt".to_owned(), 0)]);
        assert_eq!(rows(&["src/"])[1], ("src/lib.rs".to_owned(), 1));
        assert_eq!(rows(&["src/"]).len(), 4);
        assert_eq!(name("src/deep/"), "deep");
    }
}
