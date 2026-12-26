//! Named layouts and branch layouts share editor session serialization, with a separate catalog
//! per project. No buffer contents or Git operations belong to this file.

use super::*;
use crate::quick::{Item, ItemRun};
use crate::session::{Layout, Session};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Default, Serialize, Deserialize)]
struct Catalog {
    named: BTreeMap<String, Session>,
    branches: BTreeMap<String, Session>,
}

fn file(data: &Path, root: &Path) -> PathBuf {
    let id = blake3::hash(root.as_os_str().as_encoded_bytes());
    data.join("contexts").join(format!("{id}.json"))
}

impl Catalog {
    fn read(data: &Path, root: &Path) -> Result<Self, String> {
        match std::fs::read(file(data, root)) {
            Ok(text) => serde_json::from_slice(&text).map_err(|e| format!("Cannot read saved contexts. {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn write(&self, data: &Path, root: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(data.join("contexts")).map_err(|e| e.to_string())?;
        ide_vfs::write_atomic_private(&file(data, root), &bytes).map(drop).map_err(|e| e.message)
    }
}

fn empty() -> Session {
    Session {
        version: 1,
        active_pane: 0,
        layout: Layout::Pane { tabs: vec![], active: 0 },
        files: BTreeMap::new(),
        tools: None,
    }
}

/// Drop missing files and project paths that resolve outside the project, preserving the active tab
/// and pane indices as tabs disappear. A file opened from outside the project stays while it exists.
/// A dirty deleted file is already open and can still be placed in its saved pane.
/// `remote_file` tells whether a file is there when the project is on another machine.
fn prepare(
    mut snapshot: Session,
    root: &Path,
    dirty: &HashSet<PathBuf>,
    remote_file: Option<&dyn Fn(&Path) -> bool>,
) -> (Option<Session>, Vec<String>) {
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut missing = vec![];
    let mut kept = HashSet::new();
    let mut old_pane = 0;
    let mut panes = 0;
    let mut active_pane = 0;
    let mut clean = |tabs: &mut Vec<String>, active: &mut usize| {
        let selected = tabs.get(*active).cloned();
        let mut unique = HashSet::new();
        tabs.retain(|s| {
            let p = Path::new(s);
            if !unique.insert(s.clone()) {
                return false;
            }
            let there = || match remote_file {
                Some(is_file) => is_file(p),
                None => {
                    p.is_file() && (!p.starts_with(root) || p.canonicalize().is_ok_and(|p| p.starts_with(&canonical)))
                }
            };
            if ide_core::host_path::is_absolute(p, root)
                && !p.components().any(|c| c == std::path::Component::ParentDir)
                && (dirty.contains(p) || there())
            {
                kept.insert(s.clone());
                true
            } else {
                missing.push(s.clone());
                false
            }
        });
        *active = selected.and_then(|s| tabs.iter().position(|p| p == &s)).unwrap_or(0);
        if !tabs.is_empty() {
            if snapshot.active_pane == old_pane {
                active_pane = panes;
            }
            panes += 1;
        }
        old_pane += 1;
        !tabs.is_empty()
    };
    fn walk(l: &mut Layout, depth: usize, clean: &mut impl FnMut(&mut Vec<String>, &mut usize) -> bool) -> bool {
        if depth > 16 {
            return false;
        }
        match l {
            Layout::Pane { tabs, active } => clean(tabs, active),
            Layout::Split { dir, children } => {
                if !matches!(dir.as_str(), "row" | "column") {
                    return false;
                }
                children.retain_mut(|child| walk(child, depth + 1, clean));
                !children.is_empty()
            }
        }
    }
    let was_empty = matches!(&snapshot.layout, Layout::Pane { tabs, .. } if tabs.is_empty());
    if snapshot.version != 1 || !walk(&mut snapshot.layout, 0, &mut clean) && !was_empty {
        return (None, missing);
    }
    snapshot.active_pane = active_pane;
    snapshot.files.retain(|name, _| kept.contains(name));
    snapshot.tools = None;
    (Some(snapshot), missing)
}

#[derive(Default)]
pub(super) struct Tracker {
    branch: Option<String>,
    pending: Option<(u64, Session)>,
    pub(super) awaiting_layout: bool,
    pub(super) switching_layout: bool,
    undo: Option<Session>,
    generation: u64,
}

impl Tracker {
    /// Called only after a successful repository status read. A failed checkout has the old HEAD.
    fn changed(&mut self, head: Option<String>, revision: u64) -> Option<(String, String, Option<Session>)> {
        let before = self.pending.take_if(|(rev, _)| *rev != revision).map(|(_, session)| session);
        if self.branch == head {
            return None;
        }
        let from = std::mem::replace(&mut self.branch, head.clone())?;
        Some((from, head?, before))
    }
}

impl Workspace {
    fn snapshot_context(&self, cx: &App) -> Session {
        self.editors.read(cx).snapshot(cx).unwrap_or_else(empty)
    }

    pub fn save_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.session_root.clone() else { return };
        if self.editors.read(cx).restoring() {
            return self.notify(Level::Warning, "Wait for the editor layout to finish loading.", cx);
        }
        let snapshot = self.snapshot_context(cx);
        let this = cx.weak_entity();
        let prompt = Prompt {
            title: "Save Context".into(),
            body: "Name this layout. An existing context with this name will be updated.".into(),
            input: Some(String::new()),
            choices: vec![
                Choice::new("Save", move |name, _, cx| {
                    let name = name.unwrap_or_default().trim().to_owned();
                    this.update(cx, |w, cx| {
                        if name.is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control) {
                            return w.notify(Level::Warning, "Enter a context name of 1–128 characters.", cx);
                        }
                        let data = &w.backend.dirs.data;
                        let saved = Catalog::read(data, &root).and_then(|mut catalog| {
                            catalog.named.insert(name.clone(), snapshot);
                            catalog.write(data, &root)
                        });
                        match saved {
                            Ok(()) => w.notify(Level::Info, format!("Saved context “{name}”."), cx),
                            Err(e) => w.notify(Level::Error, e, cx),
                        }
                    })
                    .ok();
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn pick_context(&mut self, delete: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.session_root.clone() else { return };
        let catalog = match Catalog::read(&self.backend.dirs.data, &root) {
            Ok(c) => c,
            Err(e) => return self.notify(Level::Error, e, cx),
        };
        if catalog.named.is_empty() {
            return self.notify(Level::Info, "Use Save Context to remember this layout first.", cx);
        }
        let items = catalog
            .named
            .into_iter()
            .map(|(name, snapshot)| {
                let (this, root) = (cx.weak_entity(), root.clone());
                Item {
                    label: name.clone(),
                    detail: format!("{} files", snapshot.files.len()),
                    path: PathBuf::new(),
                    pos: None,
                    find: None,
                    pinned: false,
                    run: Some(ItemRun::new(move |window, cx| {
                        this.update(cx, |w, cx| {
                            if w.session_root.as_ref() != Some(&root) {
                                return;
                            }
                            if delete {
                                w.confirm_delete_context(name.clone(), &root, window, cx);
                            } else {
                                w.apply_context(snapshot.clone(), &name, true, window, cx);
                            }
                        })
                        .ok();
                    })),
                }
            })
            .collect();
        let title = if delete { "Delete Context" } else { "Restore Context" };
        self.quick.update(cx, |q, cx| q.pick(title.into(), items, window, cx));
    }

    fn confirm_delete_context(&mut self, name: String, root: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let (data, root, this) = (self.backend.dirs.data.clone(), root.to_owned(), cx.weak_entity());
        let prompt = Prompt {
            title: "Delete Context".into(),
            body: format!("Delete the saved layout “{name}”? Your files will stay in place."),
            input: None,
            choices: vec![
                Choice::new("Delete", move |_, _, cx| {
                    let result = Catalog::read(&data, &root).and_then(|mut c| {
                        c.named.remove(&name);
                        c.write(&data, &root)
                    });
                    if let Err(e) = result {
                        this.update(cx, |w, cx| w.notify(Level::Error, e, cx)).ok();
                    }
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn apply_context(
        &mut self,
        session: Session,
        label: &str,
        remember: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.session_root.as_deref() else { return };
        if self.editors.read(cx).restoring() {
            return self.notify(Level::Warning, "Wait for the editor layout to finish loading.", cx);
        }
        let dirty = self.editors.read(cx).dirty(cx).iter().map(|t| t.read(cx).path.clone()).collect();
        let backend = self.backend.clone();
        let on_host = move |path: &Path| backend.is_file(path);
        let remote_file = self.backend.is_remote().then_some(&on_host as &dyn Fn(&Path) -> bool);
        let (snapshot, missing) = prepare(session, root, &dirty, remote_file);
        if !missing.is_empty() {
            self.notify(
                Level::Warning,
                format!("Skipped missing or unavailable files in {label} · {}", missing.join(", ")),
                cx,
            );
        }
        let Some(snapshot) = snapshot else { return };
        self.contexts.generation += 1;
        if remember {
            self.contexts.undo = Some(self.snapshot_context(cx));
        }
        self.contexts.switching_layout = true;
        self.editors.update(cx, |area, cx| area.switch_context(&snapshot, window, cx));
        if remember {
            let (this, generation, root) = (cx.weak_entity(), self.contexts.generation, self.session_root.clone());
            self.overlay.update(cx, |o, cx| {
                o.notify_with(
                    Level::Info,
                    format!("Restored context “{label}”."),
                    vec![(
                        "Undo",
                        Rc::new(move |window, cx| {
                            this.update(cx, |w, cx| {
                                if w.session_root == root && w.contexts.generation == generation {
                                    w.undo_context(window, cx);
                                }
                            })
                            .ok();
                        }),
                    )],
                    cx,
                )
            });
        }
        cx.notify();
    }

    pub fn can_undo_context(&self) -> bool {
        self.contexts.undo.is_some()
    }

    pub fn undo_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editors.read(cx).restoring() {
            return self.notify(Level::Warning, "Wait for the editor layout to finish loading.", cx);
        }
        if let Some(session) = self.contexts.undo.take() {
            self.apply_context(session, "Undo", false, window, cx);
        }
    }

    pub(super) fn branch_changed(&mut self, git: Entity<Git>, window: &mut Window, cx: &mut Context<Self>) {
        let git = git.read(cx);
        let Some(root) = self.session_root.clone() else { return };
        if git.root() != Some(&root) || git.repo != crate::git::RepoState::Repo || git.info.is_none() {
            return;
        }
        let head = git.branch_name().map(str::to_owned);
        let enabled = self.backend.effective().vcs.restore_branch_context;
        let restoring = self.editors.read(cx).restoring();
        if git.busy.is_some() {
            if enabled && !restoring && self.contexts.pending.is_none() {
                self.contexts.pending = Some((git.revision, self.snapshot_context(cx)));
            }
            return;
        }
        // Do not consume a successful transition or snapshot a partially restored layout.
        self.contexts.awaiting_layout =
            enabled && restoring && self.contexts.branch.is_some() && self.contexts.branch != head;
        if self.contexts.awaiting_layout {
            return;
        }
        let Some((from, to, before)) = self.contexts.changed(head, git.revision) else { return };
        self.contexts.undo = None;
        self.contexts.generation += 1;
        if !enabled {
            return;
        }
        let data = &self.backend.dirs.data;
        let result = Catalog::read(data, &root).and_then(|mut catalog| {
            catalog.branches.insert(from, before.unwrap_or_else(|| self.snapshot_context(cx)));
            catalog.write(data, &root)?;
            Ok(catalog.branches.remove(&to))
        });
        match result {
            Ok(Some(next)) => self.apply_context(next, &to, true, window, cx),
            Ok(None) => {}
            Err(e) => self.notify(Level::Error, e, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::View;
    use std::prelude::v1::test;

    #[test]
    fn two_named_contexts_survive_restart_independently_of_sessions_branches_and_files() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let root = dir.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("file.txt");
        std::fs::write(&file, "unchanged").unwrap();
        let name = file.display().to_string();
        let mut session = empty();
        session.layout = Layout::Split {
            dir: "row".into(),
            children: vec![
                Layout::Pane { tabs: vec![name.clone()], active: 0 },
                Layout::Pane { tabs: vec![name.clone()], active: 0 },
            ],
        };
        session.active_pane = 1;
        session.files.insert(name.clone(), View { head: 4, anchor: 2, top_line: 1 });
        let mut catalog = Catalog::default();
        catalog.named.insert("work".into(), session.clone());
        catalog.named.insert("review".into(), empty());
        catalog.branches.insert("main".into(), session.clone());
        catalog.write(&data, &root).unwrap();
        assert_eq!(Catalog::read(&data, &root).unwrap().named, catalog.named);
        assert!(Catalog::read(&data, &data).unwrap().branches.is_empty());
        assert!(crate::session::load(&data, &root).is_none());
        catalog.named.remove("review");
        catalog.write(&data, &root).unwrap();
        let saved = Catalog::read(&data, &root).unwrap();
        assert_eq!(saved.named.len(), 1);
        assert_eq!(saved.branches["main"], session);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "unchanged");
        assert_eq!(prepare(session.clone(), &root, &HashSet::new(), None).0, Some(session.clone()));
        std::fs::remove_file(&file).unwrap();
        let (none, missing) = prepare(session.clone(), &root, &HashSet::new(), None);
        assert!(none.is_none() && missing.contains(&name));
        assert_eq!(prepare(session.clone(), &root, &HashSet::from([file]), None).0, Some(session));
    }

    #[test]
    fn an_existing_file_outside_the_project_is_kept_and_a_missing_one_reported() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        let (inner, outer, gone) = (root.join("in.txt"), dir.path().join("notes.txt"), dir.path().join("gone.txt"));
        std::fs::write(&inner, "in").unwrap();
        std::fs::write(&outer, "out").unwrap();
        let names = [&inner, &outer, &gone].map(|p| p.display().to_string());
        let mut session = empty();
        session.layout = Layout::Pane { tabs: names.to_vec(), active: 1 };
        for name in &names {
            session.files.insert(name.clone(), View { head: 1, anchor: 1, top_line: 0 });
        }
        let (kept, missing) = prepare(session, &root, &HashSet::new(), None);
        let kept = kept.unwrap();
        assert_eq!(kept.layout, Layout::Pane { tabs: names[..2].to_vec(), active: 1 });
        assert_eq!(
            kept.files.keys().cloned().collect::<HashSet<_>>(),
            HashSet::from([names[0].clone(), names[1].clone()])
        );
        assert_eq!(missing, [names[2].clone()]);
    }

    /// The project root is canonical; a tab can be spelled through a link to it, as `/var/…` is
    /// to `/private/var/…` for every temporary folder on macOS.
    #[cfg(unix)]
    #[test]
    fn a_project_file_spelled_through_a_link_to_the_project_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir_all(real.join("root")).unwrap();
        std::os::unix::fs::symlink(&real, dir.path().join("link")).unwrap();
        let file = dir.path().join("link/root/a.txt");
        std::fs::write(&file, "a").unwrap();
        let name = file.display().to_string();
        let mut session = empty();
        session.layout = Layout::Pane { tabs: vec![name.clone()], active: 0 };
        session.files.insert(name, View { head: 1, anchor: 1, top_line: 0 });
        let root = real.join("root").canonicalize().unwrap();
        let (kept, missing) = prepare(session.clone(), &root, &HashSet::new(), None);
        assert!(missing.is_empty(), "{missing:?}");
        assert_eq!(kept, Some(session));
    }

    #[test]
    fn the_files_of_a_windows_host_are_looked_up_over_there() {
        let names = ["C:/src/app/a.txt", "D:/notes.txt", "C:/src/app/gone.txt", "a.txt"].map(String::from);
        let mut session = empty();
        session.layout = Layout::Pane { tabs: names.to_vec(), active: 0 };
        let there = |p: &Path| !p.ends_with("gone.txt");
        let (kept, missing) = prepare(session, Path::new("C:/src/app"), &HashSet::new(), Some(&there));
        assert_eq!(kept.unwrap().layout, Layout::Pane { tabs: names[..2].to_vec(), active: 0 });
        assert_eq!(missing, names[2..]);
    }

    #[test]
    fn branch_tracker_only_transitions_after_head_changes() {
        let mut tracker = Tracker::default();
        assert!(tracker.changed(Some("A".into()), 1).is_none());
        tracker.pending = Some((1, empty()));
        assert!(tracker.changed(Some("A".into()), 2).is_none());
        assert!(tracker.pending.is_none());
        tracker.pending = Some((2, empty()));
        assert_eq!(tracker.changed(Some("B".into()), 3), Some(("A".into(), "B".into(), Some(empty()))));
        assert_eq!(tracker.changed(Some("A".into()), 4), Some(("B".into(), "A".into(), None)));
        assert!(tracker.changed(None, 5).is_none());
    }
}
