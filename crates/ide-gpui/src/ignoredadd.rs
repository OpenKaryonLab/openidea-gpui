//! Saving a `.gitignore` can cover new files that are already staged: offers to unstage them, once per set of files.

use crate::locale;
use crate::prompt::Level;
use crate::workspace::Workspace;
use gpui_kit::*;
use ide_host::ops::vcs;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const MAX_LISTED: usize = 5;

/// The question with the first files, shown relative to the folder of `ignore_file`.
fn message(root: &Path, ignore_file: &Path, files: &[PathBuf]) -> String {
    let shown = |path: &Path| path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/");
    let question = locale::message(
        "Unstage the new files matched by {rule}? Git will ignore them and keep the local copies.",
        "rule",
        &shown(ignore_file),
    );
    let mut listed: Vec<String> = files.iter().take(MAX_LISTED).map(|f| shown(f)).collect();
    if files.len() > MAX_LISTED {
        listed.push("…".into());
    }
    format!("{question}\n{}", listed.join(", "))
}

impl Workspace {
    pub(crate) fn offer_unstage_ignored(&mut self, ignore_file: PathBuf, cx: &mut Context<Self>) {
        let path = ignore_file.clone();
        let task = self
            .backend()
            .call_trusted(cx, move |host, w| async move { vcs::vcs_ignored_additions(&host, &w, path).await });
        cx.spawn(async move |this, cx| {
            // No repository, another version control system or Restricted Mode: nothing to offer.
            let Ok(found) = task.await else { return };
            this.update(cx, |this, cx| {
                let found: Vec<PathBuf> = found.into_iter().map(|p| p.0).collect();
                let git = this.git(cx);
                let offered: HashSet<PathBuf> = found.iter().cloned().collect();
                let before = git.update(cx, |g, _| g.ignored_offered.insert(ignore_file.clone(), offered));
                let files: Vec<PathBuf> =
                    found.into_iter().filter(|f| before.as_ref().is_none_or(|b| !b.contains(f))).collect();
                if files.is_empty() {
                    return;
                }
                let root = git.read(cx).root().map(Path::to_path_buf).unwrap_or_default();
                let text = message(&root, &ignore_file, &files);
                let unstage = Rc::new(move |_: &mut Window, cx: &mut App| {
                    let (ignore_file, files) = (ignore_file.clone(), files.clone());
                    git.update(cx, |g, cx| g.unstage_ignored(ignore_file, files, cx));
                });
                this.overlay().clone().update(cx, |o, cx| o.offer(Level::Info, text, vec![("Unstage", unstage)], cx));
            })
            .ok();
        })
        .detach();
    }
}
