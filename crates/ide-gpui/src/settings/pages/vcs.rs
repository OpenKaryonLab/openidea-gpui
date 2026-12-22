//! Version Control (web: `pages/vcs/*.tsx`): Directory Mappings, Commit, Confirmation, Issue
//! Navigation and Git, with the options the native Git integration reads when it runs.

use crate::locale::text as tr;
use crate::settings::rows::rows;
use crate::settings::{Opt, PageSpec, Section, groups};
use crate::theme::{self, metrics};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_ssh::git_creds::{self, SSH_KEY};

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("vcs", groups::VCS, "Directory Mappings")
            .order(0)
            .keywords(&["vcs", "version control", "repository roots"])
            .project_scope()
            .section(Section::plain(vec![
                Opt::list("vcs.mappings.added", "Added repository roots")
                    .hint("Comma-separated roots detection does not reach; relative to the project."),
                Opt::list("vcs.mappings.excluded", "Excluded repositories")
                    .hint("Comma-separated detected roots the IDE leaves alone."),
            ])),
        PageSpec::new("vcs.commit", groups::VCS, "Commit")
            .order(10)
            .keywords(&[
                "commit message",
                "sign-off",
                "commit options",
                "subject length",
                "large files",
                "commit checks",
                "todo",
                "clear message",
            ])
            .project_scope()
            .section(Section::plain(vec![
                Opt::toggle("vcs.git.signOff", "Sign-off commits by default")
                    .hint("The Sign-off option of the Commit window starts checked."),
                Opt::toggle("vcs.commit.clearInitialMessage", "Clear initial commit message")
                    .hint("Off, the message just committed stays in the Commit window for the next commit."),
            ]))
            .section(Section::new(
                "Commit Message Inspections",
                vec![
                    Opt::toggle("vcs.commit.limitSubject", "Limit the subject line"),
                    Opt::int("vcs.commit.subjectLimit", "Subject line length", 1, 500),
                    Opt::toggle("vcs.commit.blankLineAfterSubject", "Blank line between subject and body"),
                    Opt::toggle("vcs.commit.limitBody", "Limit body lines"),
                    Opt::int("vcs.commit.bodyLimit", "Body line length", 1, 500)
                        .hint("The Commit window warns under the message; it does not block the commit."),
                ],
            ))
            .section(Section::new(
                "Commit Checks",
                vec![
                    Opt::toggle("vcs.commit.checkTodo", "Check TODO")
                        .hint("Commit asks first when the changes add TODO items (Editor › TODO patterns)."),
                    Opt::toggle("vcs.git.warnLargeFiles", "Warn when committing large files"),
                    Opt::int("vcs.git.largeFileMb", "Large file size (MB)", 1, 10_000)
                        .hint("Commit asks first when a selected file is larger; not in Git LFS repositories."),
                ],
            )),
        PageSpec::new("vcs.confirmation", groups::VCS, "Confirmation")
            .order(20)
            .keywords(&[
                "confirm",
                "dialog",
                "drop commits",
                "add to git",
                "new files",
                "stage deletion",
                "update options",
                "patch",
                "reveal",
            ])
            .project_scope()
            .section(Section::plain(vec![
                Opt::select(
                    "vcs.confirmation.onCreate",
                    "When files are created",
                    &[("ask", "Ask"), ("silently", "Add to Git"), ("never", "Do not add")],
                )
                .hint("Files created in the Project view or with Save As that Git sees as new."),
                Opt::select(
                    "vcs.confirmation.onDelete",
                    "When files are deleted",
                    &[("ask", "Ask"), ("silently", "Stage the deletion"), ("never", "Do not stage")],
                )
                .hint("Tracked files deleted in the Project view or the Commit window."),
                Opt::toggle("vcs.confirmation.showUpdateOptions", "Show options before Update Project")
                    .hint("Off, Update Project updates at once with the update method of the Git page."),
                Opt::toggle("vcs.confirmation.confirmDropCommits", "Confirm before dropping commits"),
                Opt::select(
                    "vcs.confirmation.onPatchCreated",
                    "After a patch is created",
                    &[("ask", "Ask"), ("no", "Do nothing"), ("reveal", "Show in the file manager")],
                ),
            ])),
        PageSpec::new("vcs.changelists", groups::VCS, "Changelists")
            .order(25)
            .keywords(&["changelist", "change list", "cherry-pick", "revert", "conflict"])
            .project_scope()
            .section(Section::plain(vec![
                Opt::toggle("vcs.createChangelistsAutomatically", "Create changelists automatically").hint(
                    "A Cherry-pick or Revert from the Git log that stops on conflicts puts the changes it leaves into a changelist named after the commit (the operation's name for several commits). A list of that name is reused; a new one goes away once its changes are committed or reverted.",
                ),
            ])),
        PageSpec::new("vcs.issueNavigation", groups::VCS, "Issue Navigation")
            .order(30)
            .keywords(&["issue links", "issue tracker", "jira", "youtrack", "commit message links"])
            .project_scope()
            .section(Section::plain(vec![rows(
                "Issue links",
                "vcs.issueNavigation",
                &[
                    ("pattern", "Issue ID pattern, e.g. [A-Z]+-\\d+"),
                    ("link", "Link: $0 is the match, $1… its groups, e.g. https://tracker/browse/$0"),
                ],
                &["issue pattern", "link"],
            )])),
        PageSpec::new("vcs.git", groups::VCS, "Git")
            .order(40)
            .keywords(&["git executable", "update method", "rebase", "protected branches", "inline blame", "staging"])
            .project_scope()
            .section(Section::plain(vec![
                Opt::text("vcs.git.executable", "Path to Git executable").hint("Empty: git on PATH."),
                Opt::select("vcs.git.updateMethod", "Update method", &[("merge", "Merge"), ("rebase", "Rebase")])
                    .hint("Update of the branch menu pulls the current branch with it."),
                Opt::text("vcs.git.protectedBranches", "Protected branches")
                    .hint("Branch name globs, separated by ; — force push to them is prohibited."),
                Opt::toggle(
                    "vcs.git.showBranchInProjectView",
                    "Show the current branch beside repository roots in the Project view",
                )
                .hint("Only applies to projects with several Git repositories."),
                Opt::toggle(
                    "vcs.git.showSyncDetailsInProjectView",
                    "Also show incoming/outgoing commits and local changes in the Project view",
                )
                .hint("Only applies to projects with several Git repositories and when the branch is shown."),
                Opt::toggle("vcs.git.inlineBlame", "Show inline blame for the current line"),
                Opt::toggle("vcs.git.stagingArea", "Enable staging area"),
                Opt::toggle("vcs.restoreBranchContext", "Restore editor context on branch switch")
                    .hint("Save tabs and carets per branch. Undo changes only the editor layout."),
                passwords(),
            ])),
    ]
}

/// The logins and SSH key passphrases git's prompts are answered with, each with Forget (at once, not on Apply).
fn passwords() -> Opt {
    let words = ["git passwords", "credentials", "ssh key passphrase", "forget password"];
    Opt::custom("Passwords", &words, |_, _, _, cx| {
        let p = *theme::palette(cx);
        let saved = git_creds::get().map(|store| store.list()).unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(tr(
                "Credentials the IDE answers git's HTTPS prompts and SSH key passphrase prompts with. A rejected one is forgotten automatically.",
            )))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .border_1()
                    .border_color(p.border)
                    .rounded(metrics::control_radius())
                    .when(saved.is_empty(), |d| {
                        d.child(div().px_2().py_1().text_color(p.fg_muted).child(tr("No saved passwords")))
                    })
                    .children(saved.into_iter().enumerate().map(|(i, key)| {
                        let label = match key.strip_prefix(SSH_KEY) {
                            Some(file) => format!("{} {file}", tr("SSH Key Passphrase")),
                            None => key.clone(),
                        };
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .child(div().flex_1().min_w_0().truncate().child(label))
                            .child(
                                Button::new(("git-password-forget", i))
                                    .debug_selector(move || format!("git-password-forget-{i}"))
                                    .xsmall()
                                    .label(tr("Forget"))
                                    .on_click(move |_, window, _| {
                                        if let Some(store) = git_creds::get() {
                                            store.forget(&key);
                                        }
                                        window.refresh();
                                    }),
                            )
                    })),
            )
            .into_any_element()
    })
}
