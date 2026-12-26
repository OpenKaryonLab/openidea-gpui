//! Commit This Change of the gutter popup: commits one block of a file against HEAD. The other changes of the file, the
//! staged files and the draft of the Commit window stay as they are.

use super::{Git, submodules};
use crate::prompt::{Choice, Prompt};
use gpui_kit::*;
use ide_core::error::ErrorKind;
use ide_core::{IdeError, IdeResult, IpcPath, RequestId};
use ide_host::ops::vcs::commands as vcs;
use ide_vcs::{ChangeKind, CommitOptions, HunkRange, LineHunk, PartialCommitFile, PreparedPartialCommit};
use std::path::PathBuf;

/// A change as the gutter shows it: its lines against HEAD and its text in the editor.
#[derive(Clone, Debug)]
pub struct ShownHunk {
    pub path: PathBuf,
    pub hunk: LineHunk,
    pub new_text: String,
}

fn refused(text: &str) -> IdeError {
    IdeError::new(ErrorKind::Unavailable, crate::locale::text(text).to_string())
}

fn stale() -> IdeError {
    refused("The change is no longer the same. Review it and try again.")
}

fn lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// `count` lines of `text` from line `start`, with their line ends.
pub fn lines_of(text: &str, start: u32, count: u32) -> String {
    text.split_inclusive('\n').skip(start as usize).take(count as usize).collect()
}

/// `text` with `count` lines from `start` replaced by `new`.
fn replaced(text: &str, start: u32, count: u32, new: &str) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let from = (start as usize).min(lines.len());
    let to = (from + count as usize).min(lines.len());
    [lines[..from].concat(), new.to_owned(), lines[to..].concat()].concat()
}

/// The text the index gets back after the commit: `index` with `hunk` (its lines counted in `head`) applied. `None`
/// when a staged change touches the same lines, so that neither can be kept without the other.
fn staged_with(head: &str, index: &str, hunk: &LineHunk, new_text: &str) -> Option<String> {
    let (from, to) = (hunk.old_start, hunk.old_start + hunk.old_lines);
    let mut shift = 0i64;
    for staged in ide_vcs::diff_hunks(head, index) {
        let (first, end) = (staged.old_start, staged.old_start + staged.old_lines);
        if end < from {
            shift += i64::from(staged.lines) - i64::from(staged.old_lines);
        } else if first <= to {
            return None;
        }
    }
    let start = u32::try_from(i64::from(from) + shift).ok()?;
    Some(replaced(index, start, hunk.old_lines, new_text))
}

impl Git {
    /// Asks for the message of a commit of only `shown`.
    pub fn ask_commit_hunk(&mut self, shown: ShownHunk, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        let name = shown.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let body = "Only this change of {name} is committed; other changes and staged files stay as they are.";
        let prompt = Prompt {
            title: "Commit This Change".into(),
            body: crate::locale::message(body, "name", &name),
            input: Some(String::new()),
            choices: vec![
                Choice::new("Commit", move |text, _, cx| {
                    let message = text.unwrap_or_default().trim().to_owned();
                    git.update(cx, |g, cx| g.commit_hunk(shown, message, cx));
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    pub fn commit_hunk(&mut self, shown: ShownHunk, message: String, cx: &mut Context<Self>) {
        if let Some(why) = self.commit_block_for(&message, false, 1) {
            return self.fail(crate::locale::text(why).to_string(), cx);
        }
        self.after_saving(move |this, cx| this.do_commit_hunk(shown, message, cx), cx);
    }

    fn do_commit_hunk(&mut self, shown: ShownHunk, message: String, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let roots = self.root_paths();
        let Some(root) = submodules::owner_of(&roots, &shown.path).cloned() else { return };
        let panel = self.workspace.read_with(cx, |w, _| w.commit_panel()).ok();
        let (sign_off, run_hooks) =
            panel.map_or((false, true), |p| p.read_with(cx, |p, _| (p.sign_off(), p.runs_hooks())));
        let (text, path) = (message.clone(), shown.path.clone());
        let id = RequestId::next();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            commit(&host, &w, &roots, root, shown, message, sign_off, run_hooks, id).await
        });
        self.exec("Committing\u{2026}", task, cx, move |this, lost, cx| {
            this.remember(text);
            this.log_wanted.then(|| this.reload_log(cx));
            this.before_commit = vec![path];
            this.done(crate::locale::text("Change committed").to_string(), cx);
            if let Some(why) = lost {
                let title = crate::locale::text("Change committed, but could not restore staged changes");
                this.fail(format!("{title}\n\n{why}"), cx);
            }
        });
        self.committing = Some((id, ide_core::CancellationToken::new()));
    }
}

/// Commits `shown` once it is certain that Git sees the very change the editor showed; the message says why the staged
/// changes of the file could not be put back, if so.
#[allow(clippy::too_many_arguments)]
async fn commit(
    host: &ide_host::Host,
    w: &str,
    roots: &[PathBuf],
    root: PathBuf,
    shown: ShownHunk,
    message: String,
    sign_off: bool,
    run_hooks: bool,
    request: RequestId,
) -> IdeResult<Option<String>> {
    let ShownHunk { path, hunk, new_text } = shown;
    if crate::backend::effective_settings(host, w).vcs.git.staging_area {
        return Err(refused("With the staging area, stage the change and commit it"));
    }
    let status = ide_host::ops::vcs::vcs_status(host, w).await?;
    let conflicted = |c: &ide_vcs::FileStatus| [c.staged, c.unstaged].contains(&Some(ChangeKind::Conflicted));
    if status.iter().any(|c| submodules::owner_of(roots, &c.path.0) == Some(&root) && conflicted(c)) {
        return Err(refused("Resolve merge conflicts before committing"));
    }
    if vcs::vcs_branch_info(host, w, Some(root.clone())).await?.operation.is_some() {
        return Err(refused("Finish the Git operation before committing a single change."));
    }
    let file = status.into_iter().find(|c| c.path.0 == path).ok_or_else(stale)?;
    if file.renamed_from.is_some() {
        return Err(refused("A renamed file is committed as a whole"));
    }
    let base = vcs::vcs_file_at(host, w, path.clone(), Some("HEAD".into())).await?.ok_or_else(stale)?;
    let (head, disk) = (lf(&base), lf(&crate::backend::read_text(host, &path)?));
    let same = |h: &LineHunk| {
        (h.start, h.lines, h.old_start, h.old_lines) == (hunk.start, hunk.lines, hunk.old_start, hunk.old_lines)
            && lf(&h.old_text) == lf(&hunk.old_text)
            && lines_of(&disk, h.start, h.lines) == lf(&new_text)
    };
    if !vcs::vcs_diff_hunks(head.clone(), disk.clone()).await.iter().any(same) {
        return Err(stale());
    }
    let new_text = lf(&new_text);
    let selected = replaced(&head, hunk.old_start, hunk.old_lines, &new_text);
    // A partial commit makes the file's index entry match the new commit: independent staged edits go back on top.
    let mut restore = None;
    if file.staged.is_some() {
        let index = vcs::vcs_staged_text(host, w, path.clone()).await?;
        let before = vcs::vcs_file_mode(host, w, path.clone(), Some("HEAD".into())).await?;
        let after = vcs::vcs_file_mode(host, w, path.clone(), Some(":0".into())).await?;
        let index = index.filter(|_| before == after).map(|i| lf(&i.text));
        let kept = index.and_then(|i| {
            let done = i == selected;
            if done { Some(i) } else { staged_with(&head, &i, &hunk, &new_text) }
        });
        let lost = "Cannot preserve the staged changes in this file. Review them before committing.";
        restore = Some(kept.ok_or_else(|| refused(lost))?).filter(|text| *text != selected);
    }
    let range =
        HunkRange { start: hunk.start, lines: hunk.lines, old_start: hunk.old_start, old_lines: hunk.old_lines };
    let options = CommitOptions {
        sign_off,
        run_hooks,
        partial: vec![PartialCommitFile {
            path: IpcPath(path.clone()),
            hunks: vec![range],
            line_hunks: Vec::new(),
            // The backend checks the selected text once more when it writes the temporary index.
            prepared: Some(PreparedPartialCommit { before: selected.clone(), text: selected.clone() }),
        }],
        // The whole root, not the listed files: staged files hidden from the status stay out too.
        exclude: vec![IpcPath(root.clone())],
        ..Default::default()
    };
    vcs::vcs_commit(host, w, Some(root), message, options, request).await?;
    let Some(restore) = restore else { return Ok(None) };
    let put_back = async {
        let entry = vcs::vcs_staged_text(host, w, path.clone()).await?.filter(|e| lf(&e.text) == selected);
        vcs::vcs_save_staged_text(host, w, path, entry.ok_or_else(stale)?.version, restore).await
    };
    Ok(put_back.await.err().map(|e| e.message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn staged_edits_elsewhere_stay_on_top_of_the_committed_change() {
        let head = "a\nb\nc\nd\ne\n";
        let work = "a\nb\nc\nd\nE\n";
        let hunk = &ide_vcs::diff_hunks(head, work)[0];
        assert_eq!(staged_with(head, "0\na\nb\nc\nd\ne\n", hunk, "E\n").unwrap(), "0\na\nb\nc\nd\nE\n");
        assert_eq!(staged_with(head, "a\nb\nc\nd\nX\n", hunk, "E\n"), None, "both changed the same line");
        assert_eq!(replaced(head, 4, 1, "E\n"), work);
        assert_eq!(lines_of(work, 3, 2), "d\nE\n");
    }
}
