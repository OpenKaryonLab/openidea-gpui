//! Window-level behaviour: the window title, switching between project windows, hiding the tool windows of a side,
//! maximizing the active view and Rename Project.
use super::*;

/// A side of the window with tool windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Left,
    Right,
    Bottom,
}

impl Side {
    pub fn of(tool: ToolId) -> Self {
        if tool.is_right() {
            Side::Right
        } else if tool.is_left() {
            Side::Left
        } else {
            Side::Bottom
        }
    }
}

/// What Toggle and Maximize Active View put back: the tool windows they closed.
#[derive(Default)]
pub(super) struct Hidden {
    sides: HashMap<Side, Vec<ToolId>>,
    all: Vec<ToolId>,
    /// Maximize Active View maximized the editor: the tool windows it closed, and whether it squeezed the splits.
    editor: Option<(Vec<ToolId>, bool)>,
}

/// Whether `root` is the top folder of a linked Git worktree: its `.git` file names a Git directory that shares
/// another one (a submodule's does not).
pub fn is_linked_worktree(root: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(root.join(".git")) else { return false };
    let Some(dir) = text.lines().next().and_then(|l| l.strip_prefix("gitdir:")) else { return false };
    root.join(dir.trim()).join("commondir").is_file()
}

impl Workspace {
    /// `<project> — KaryoForge`; the window of a linked worktree also names its branch.
    pub(super) fn update_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let git = self.git_bar.read(cx).git().read(cx);
        let branch = git.info.as_ref().and_then(|i| i.head.as_deref());
        let branch = branch.filter(|_| project.linked_worktree && git.root() == Some(project.root.as_path()));
        let branch = branch.map(|b| format!(" ({b})")).unwrap_or_default();
        let on = self.remote.as_ref().map(|s| format!(" [{}]", s.read(cx).label())).unwrap_or_default();
        let title = format!("{}{branch}{on} \u{2014} {}", project.name, crate::commands::PRODUCT);
        if self.title != title {
            window.set_window_title(&title);
            self.title = title;
        }
    }

    /// Reads the project's display name again (Rename Project, or an edit of the settings file).
    pub(super) fn update_project_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(open) = self.backend.host.project(&self.backend.window) else { return };
        let info = ops::project::info(&open);
        let Some(project) = self.project.as_mut().filter(|p| *p.root == *info.root && p.name != info.name) else {
            return;
        };
        project.name = info.name;
        if let Err(e) = self.backend.recent.rename(&project.root, Some(&info.display_name)) {
            tracing::warn!("recent projects: {e}");
        }
        self.update_title(window, cx);
        cx.notify();
    }

    /// File › Rename Project…: the name shown for the project; an empty one restores the folder's.
    pub fn rename_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        let ws = cx.weak_entity();
        let prompt = Prompt {
            title: crate::locale::text("Rename Project").to_string(),
            body: crate::locale::text("Project name (empty: the folder name):").to_string(),
            input: Some(project.name.clone()),
            choices: vec![
                Choice::new("Rename", move |name, _, cx| {
                    let Some(name) = name else { return };
                    ws.update(cx, |w, cx| {
                        let task = w.backend.call(cx, move |host, window| async move {
                            let run = host.clone();
                            host.blocking(move || ops::project::rename(&run, &window, &name).map(drop)).await
                        });
                        cx.spawn(async move |w, cx| {
                            let result = task.await;
                            w.update(cx, |w, cx| match result {
                                Ok(()) => w.backend.emit(IdeEvent::SettingsChanged { key: "settings.toml".into() }),
                                Err(e) => w.notify(Level::Error, e.message, cx),
                            })
                            .ok();
                        })
                        .detach();
                    })
                    .ok();
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Brings the project window `step` places after this one to the front, in the order they were opened.
    pub fn switch_project_window(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let own = window.window_handle();
        let handles: Vec<_> = Workspace::live(cx).into_iter().map(|(handle, _)| handle).collect();
        let Some(at) = handles.iter().position(|h| *h == own).filter(|_| handles.len() > 1) else { return };
        let next = handles[(at as isize + step).rem_euclid(handles.len() as isize) as usize];
        cx.defer(move |cx| {
            next.update(cx, |_, window, _| window.activate_window()).ok();
        });
    }

    /// The tool windows shown now.
    pub fn shown_tools(&self) -> Vec<ToolId> {
        [self.left, self.left_low, self.right, self.bottom].into_iter().flatten().collect()
    }

    /// The tool window that has the focus.
    pub fn focused_tool(&self, window: &Window, cx: &App) -> Option<ToolId> {
        self.shown_tools().into_iter().find(|t| match t {
            ToolId::Plugin(p) => {
                self.plugin_panels.get(&p.key).is_some_and(|v| v.read(cx).focus_handle(cx).contains_focused(window, cx))
            }
            _ => self.tool_focus[t].contains_focused(window, cx),
        })
    }

    /// Closes `tools`; the editor gets the focus one of them had.
    fn hide_tools(&mut self, tools: &[ToolId], window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.focused_tool(window, cx).is_some_and(|t| tools.contains(&t));
        for tool in tools {
            *self.slot(*tool) = None;
            if self.maximized == Some(*tool) {
                self.maximized = None;
            }
        }
        if focused {
            self.focus_editor(window, cx);
        }
        self.schedule_session_save(cx);
        cx.notify();
    }

    fn focus_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.editors.read(cx).active().cloned() {
            view.update(cx, |v, cx| v.request_focus(cx));
        }
        window.focus(&self.focus, cx);
    }

    /// Toggle Left / Right / Bottom Tool Windows: hides the side's windows, or shows the ones it hid before, else the
    /// side's first window with a stripe button.
    pub fn toggle_side(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        let shown: Vec<_> = self.shown_tools().into_iter().filter(|t| Side::of(*t) == side).collect();
        if !shown.is_empty() {
            self.hide_tools(&shown, window, cx);
            self.hidden.sides.insert(side, shown);
            return;
        }
        let mut back = self.hidden.sides.remove(&side).unwrap_or_default();
        if back.is_empty() {
            back.extend(ToolId::ALL.into_iter().find(|t| Side::of(*t) == side && self.pinned.contains(t)));
        }
        for tool in back {
            self.show_tool(tool, cx);
        }
    }

    /// Hide All Tool Windows, and Restore Windows when none is shown.
    pub fn toggle_all_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.shown_tools();
        if shown.is_empty() {
            for tool in std::mem::take(&mut self.hidden.all) {
                self.show_tool(tool, cx);
            }
        } else {
            self.hide_tools(&shown, window, cx);
            self.hidden.all = shown;
        }
    }

    /// Maximize Tool Window: the focused one, or the one that is maximized.
    pub fn maximize_focused_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tool) = self.maximized.or_else(|| self.focused_tool(window, cx)) {
            self.toggle_maximized(tool, cx);
        }
    }

    /// Maximize Active View: a focused tool window is maximized; in the editor the tool windows close and the other
    /// splits are squeezed. The next call puts back what the last one changed.
    pub fn maximize_active_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.maximized.is_some() || self.focused_tool(window, cx).is_some() {
            return self.maximize_focused_tool(window, cx);
        }
        let split = self.editors.read(cx).maximized();
        if let Some((tools, squeezed)) = self.hidden.editor.take()
            && self.shown_tools().is_empty()
        {
            for tool in tools {
                self.show_tool(tool, cx);
            }
            if squeezed && split {
                self.editors.update(cx, |a, cx| a.toggle_maximized(cx));
            }
            return;
        }
        let shown = self.shown_tools();
        self.hide_tools(&shown, window, cx);
        if !split {
            self.editors.update(cx, |a, cx| a.toggle_maximized(cx));
        }
        let squeezed = !split && self.editors.read(cx).maximized();
        self.hidden.editor = (!shown.is_empty() || squeezed).then_some((shown, squeezed));
    }

    /// Select Next / Previous Tab: the tabs of the focused tool window when it has several, else the editor's.
    pub fn select_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let taken = match self.focused_tool(window, cx) {
            Some(ToolId::Terminal) => self.term.update(cx, |t, cx| t.cycle_tab(step, window, cx)),
            Some(ToolId::Run) => self.run_bar.read(cx).run().clone().update(cx, |r, cx| r.cycle_tab(step, cx)),
            Some(ToolId::Search) => self.search_panel.update(cx, |p, cx| p.cycle_tab(step, cx)),
            _ => false,
        };
        if !taken {
            self.editors.update(cx, |a, cx| a.next(step, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn a_linked_worktree_is_told_from_a_checkout_and_a_submodule() {
        let dir = tempfile::tempdir().unwrap();
        let (tree, git) = (dir.path().join("tree"), dir.path().join("main/.git/worktrees/tree"));
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::create_dir_all(&git).unwrap();
        assert!(!is_linked_worktree(&tree));
        std::fs::write(tree.join(".git"), format!("gitdir: {}\n", git.display())).unwrap();
        assert!(!is_linked_worktree(&tree), "a submodule's Git directory stands alone");
        std::fs::write(git.join("commondir"), "../..\n").unwrap();
        assert!(is_linked_worktree(&tree));
        std::fs::write(tree.join(".git"), "gitdir: ../main/.git/worktrees/tree\n").unwrap();
        assert!(is_linked_worktree(&tree), "relative paths (worktree.useRelativePaths)");
        assert!(!is_linked_worktree(&dir.path().join("main")), "the main checkout has a .git folder");
    }
}
