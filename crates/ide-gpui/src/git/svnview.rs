//! The Subversion windows (`svnIncoming.tsx`, `svnWorkingCopies.tsx`, `svnBrowser.tsx`): Incoming Changes, the
//! revisions on the server after the ones checked out; Working Copies, what each checkout is; and the browser of a
//! repository, with the history and the text of what is selected.

use super::Git;
use crate::ctxpop::{self, Row};
use crate::locale;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::RequestId;
use ide_host::ops::Channel;
use ide_host::ops::svn::{
    self, SvnDepth, SvnIncomingPath, SvnIncomingRevision, SvnIncomingRevisions, SvnRemoteEntry, SvnUpdateOptions,
    SvnWorkingCopyInfo,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// The frame of a list in these windows.
fn framed(id: &'static str, p: &theme::Palette) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .min_w_0()
        .overflow_y_scroll()
        .rounded(metrics::control_radius())
        .border_1()
        .border_color(p.border)
}

fn row(id: String, on: bool, p: &theme::Palette) -> Stateful<Div> {
    let (selected, hover) = (p.selected, p.hover);
    div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id.clone())
        .h(px(22.))
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .when(on, |d| d.bg(selected))
        .when(!on, |d| d.hover(|d| d.bg(hover)))
}

fn hint(text: &str, p: &theme::Palette) -> Div {
    div().p_2().text_color(p.fg_muted).child(locale::text(text))
}

/// The row `up` or `down` goes to from `at` in a list of `n`.
fn stepped(key: &str, at: Option<usize>, n: usize) -> Option<usize> {
    let to = match (key, at) {
        ("down", None) | ("home", _) => 0,
        ("up", None) | ("end", _) => n.checked_sub(1)?,
        ("down", Some(i)) => (i + 1).min(n.checked_sub(1)?),
        ("up", Some(i)) => i.saturating_sub(1),
        _ => return None,
    };
    (to < n).then_some(to)
}

// ---------------------------------------------------------------------------
// Incoming Changes

/// The files of revision `r`, each with the repository path its left side is read at (`None`: it had none). A file
/// added as a copy of one the revision deleted is a move: its left side is the old path and the deletion is no row of
/// its own. A file changed under a copied folder is compared with its place in the folder copied.
pub fn revision_changes(r: &SvnIncomingRevision) -> Vec<(SvnIncomingPath, Option<String>)> {
    let deleted: HashSet<&str> = r.paths.iter().filter(|p| p.action == "D").map(|p| p.path.as_str()).collect();
    let copies: Vec<(&str, &str)> = r
        .paths
        .iter()
        .filter(|p| matches!(p.action.as_str(), "A" | "R"))
        .filter_map(|p| Some((p.path.as_str(), p.copy_from.as_deref()?)))
        .collect();
    let moved: HashSet<&str> = copies.iter().map(|c| c.1).filter(|from| deleted.contains(from)).collect();
    let before = |p: &SvnIncomingPath| match &p.copy_from {
        Some(from) => moved.contains(from.as_str()).then(|| from.clone()),
        None => {
            let folder = copies.iter().find_map(|(to, from)| {
                let rest = p.path.strip_prefix(to).filter(|rest| rest.starts_with('/'))?;
                Some(format!("{from}{rest}"))
            });
            match p.action.as_str() {
                "A" => None,
                _ => folder.or_else(|| Some(p.path.clone())),
            }
        }
    };
    let shown = r.paths.iter().filter(|p| !(p.action == "D" && moved.contains(p.path.as_str())));
    shown.map(|p| (p.clone(), before(p))).collect()
}

/// The day a revision was committed on: Today, Yesterday or the date.
fn day(ms: f64) -> String {
    let zone = jiff::tz::TimeZone::system();
    let Ok(at) = jiff::Timestamp::from_millisecond(ms as i64) else { return String::new() };
    let (at, now) = (at.to_zoned(zone.clone()).date(), jiff::Timestamp::now().to_zoned(zone).date());
    if at == now {
        locale::text("Today").to_string()
    } else if now.yesterday().is_ok_and(|y| y == at) {
        locale::text("Yesterday").to_string()
    } else {
        at.to_string()
    }
}

pub struct Incoming {
    git: Entity<Git>,
    workspace: WeakEntity<Workspace>,
    data: SvnIncomingRevisions,
    by_user: bool,
    selected: Option<usize>,
    loading: bool,
    error: Option<String>,
    request: Option<RequestId>,
    focus: FocusHandle,
    task: Option<Task<()>>,
}

pub fn open_incoming(
    git: Entity<Git>,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Incoming> {
    let view = cx.new(|cx| {
        let mut this = Incoming {
            git,
            workspace,
            data: SvnIncomingRevisions::default(),
            by_user: false,
            selected: None,
            loading: false,
            error: None,
            request: None,
            focus: cx.focus_handle(),
            task: None,
        };
        this.load(cx);
        this
    });
    let (body, focus) = (view.clone(), view.read(cx).focus.clone());
    window.open_dialog(cx, move |d, _, _| {
        d.title(locale::text("Subversion Incoming Changes")).w(px(820.)).child(body.clone())
    });
    window.defer(cx, move |window, cx| focus.focus(window, cx));
    view
}

impl Incoming {
    pub fn is_busy(&self) -> bool {
        self.loading
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn revisions(&self) -> &[SvnIncomingRevision] {
        &self.data.revisions
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        let backend = self.git.read(cx).backend().clone();
        if let Some(old) = self.request.take() {
            backend.host.cancel_request(old);
        }
        let request = RequestId::next();
        self.request = Some(request);
        self.loading = true;
        let task = backend.call_trusted(cx, move |host, w| async move {
            svn::svn_incoming_revisions(&host, &w, request, false).await
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                (this.loading, this.request, this.selected) = (false, None, None);
                match result {
                    Ok(data) => {
                        let errors: Vec<_> = data.errors.iter().map(|e| format!("{}: {}", e.root, e.message)).collect();
                        this.error = Some(errors.join("\n")).filter(|e| !e.is_empty());
                        this.data = data;
                        this.sort();
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn group(&self, r: &SvnIncomingRevision) -> String {
        match self.by_user {
            false => day(r.time_ms),
            true if r.author.is_empty() => locale::text("<no author>").to_string(),
            true => r.author.clone(),
        }
    }

    /// Newest first; by user, the user with the newest revision first.
    fn sort(&mut self) {
        let mut all = std::mem::take(&mut self.data.revisions);
        all.sort_by(|a, b| b.time_ms.total_cmp(&a.time_ms).then(b.revision.cmp(&a.revision)));
        if self.by_user {
            let mut order: Vec<String> = Vec::new();
            for r in &all {
                if !order.contains(&r.author) {
                    order.push(r.author.clone());
                }
            }
            all.sort_by_key(|r| order.iter().position(|a| *a == r.author));
        }
        self.data.revisions = all;
    }

    pub fn group_by_user(&mut self, on: bool, cx: &mut Context<Self>) {
        let was = self.selected.and_then(|i| self.data.revisions.get(i)).map(|r| (r.root.clone(), r.revision));
        self.by_user = on;
        self.sort();
        self.selected =
            was.and_then(|(root, n)| self.data.revisions.iter().position(|r| r.root == root && r.revision == n));
        cx.notify();
    }

    pub fn select(&mut self, i: usize, cx: &mut Context<Self>) {
        self.selected = (i < self.data.revisions.len()).then_some(i);
        cx.notify();
    }

    /// The files of the selected revision.
    pub fn files(&self) -> Vec<(SvnIncomingPath, Option<String>)> {
        self.selected.and_then(|i| self.data.revisions.get(i)).map(revision_changes).unwrap_or_default()
    }

    /// Shows what the selected revision changed in its file `i`; this window makes way for the diff.
    pub fn show_diff(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, before)) = self.files().into_iter().nth(i).filter(|(p, _)| p.kind != "dir") else { return };
        let Some(r) = self.selected.and_then(|i| self.data.revisions.get(i)) else { return };
        let (repo, at) = (PathBuf::from(&r.root), r.revision);
        let names = (format!("r{}", at.saturating_sub(1)), format!("r{at}"));
        let shown = PathBuf::from(path.local.as_deref().unwrap_or(&path.path));
        let after = (path.action != "D").then_some(path.path);
        let task = self.git.read(cx).backend().call_trusted(cx, move |host, w| async move {
            let mut sides = Vec::new();
            for (path, revision) in [(before, at.saturating_sub(1)), (after, at)] {
                sides.push(match path {
                    Some(path) => {
                        svn::svn_repository_file_at(&host, &w, repo.clone(), path, revision.to_string()).await?
                    }
                    None => None,
                });
            }
            let after = sides.pop().flatten().unwrap_or_default();
            Ok((sides.pop().flatten().unwrap_or_default(), after))
        });
        let ws = self.workspace.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(sides) => window.defer(cx, move |window, cx| {
                    window.close_dialog(cx);
                    ws.update(cx, |w, cx| w.open_texts_diff(shown, sides, names, cx)).ok();
                }),
                Err(e) => {
                    this.error = Some(e.message);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn update_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let git = self.git.clone();
        window.defer(cx, move |window, cx| {
            window.close_dialog(cx);
            git.update(cx, |g, cx| {
                let roots = g.svn_roots();
                g.svn_update(roots, cx)
            });
        });
    }
}

impl Render for Incoming {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let mut list: Vec<AnyElement> = Vec::new();
        let mut last = None;
        for (i, r) in self.data.revisions.iter().enumerate() {
            let group = self.group(r);
            if last.as_ref() != Some(&group) {
                let head = div().px_2().pt_1().text_size(metrics::fs_small()).text_color(p.fg_muted);
                list.push(head.child(group.clone()).into_any_element());
                last = Some(group);
            }
            let summary = r.message.trim().replace("\r\n", "\n").replace('\n', " // ");
            list.push(
                row(format!("svn-incoming-{i}"), self.selected == Some(i), &p)
                    .child(div().flex_none().text_color(p.fg_muted).child(format!("r{}", r.revision)))
                    .child(div().flex_1().min_w_0().truncate().child(summary))
                    .child(div().flex_none().text_color(p.fg_muted).child(r.author.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| this.select(i, cx)))
                    .into_any_element(),
            );
        }
        let files = self.files().into_iter().enumerate().map(|(i, (path, before))| {
            let color = match path.action.as_str() {
                "A" => p.vcs_added,
                "D" => p.vcs_deleted,
                _ => p.vcs_modified,
            };
            let from = before.filter(|b| *b != path.path).map(|b| format!("\u{2190} {b}"));
            row(format!("svn-incoming-file-{i}"), false, &p)
                .child(div().min_w_0().truncate().text_color(color).child(path.path))
                .children(from.map(|f| div().min_w_0().truncate().text_color(p.fg_muted).child(f)))
                .on_click(cx.listener(move |this, _, window, cx| this.show_diff(i, window, cx)))
        });
        let empty = self.data.revisions.is_empty();
        let message = self.selected.and_then(|i| self.data.revisions.get(i)).map(|r| r.message.trim().to_owned());
        div()
            .flex()
            .flex_col()
            .gap_2()
            .text_size(metrics::fs_ui())
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        Button::new("svn-incoming-refresh")
                            .small()
                            .label("Refresh")
                            .disabled(self.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
                    )
                    .child(
                        Button::new("svn-incoming-by-user")
                            .debug_selector(|| "svn-incoming-by-user".into())
                            .small()
                            .label(locale::text("Group by User"))
                            .when(self.by_user, |b| b.primary())
                            .on_click(cx.listener(|this, _, _, cx| this.group_by_user(!this.by_user, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("svn-incoming-update")
                            .debug_selector(|| "svn-incoming-update".into())
                            .small()
                            .primary()
                            .label(locale::text("Update Project"))
                            .disabled(empty || self.loading)
                            .on_click(cx.listener(|this, _, window, cx| this.update_all(window, cx))),
                    ),
            )
            .child(
                div()
                    .h(px(360.))
                    .flex()
                    .gap_2()
                    .child(
                        framed("svn-incoming", &p)
                            .flex_1()
                            .track_focus(&self.focus)
                            .focus(|d| d.border_color(p.accent))
                            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                                let n = this.data.revisions.len();
                                if e.keystroke.key == "enter" {
                                    cx.stop_propagation();
                                    this.show_diff(0, window, cx);
                                } else if let Some(i) = stepped(&e.keystroke.key, this.selected, n) {
                                    cx.stop_propagation();
                                    this.select(i, cx);
                                }
                            }))
                            .when(self.loading, |d| d.child(hint("Loading\u{2026}", &p)))
                            .when(empty && !self.loading && self.error.is_none(), |d| {
                                d.child(hint("The working copy is up to date", &p))
                            })
                            .children(list),
                    )
                    .child(
                        framed("svn-incoming-files", &p)
                            .w(px(320.))
                            .flex_none()
                            .children(message.map(|m| div().p_2().border_b_1().border_color(p.border).child(m)))
                            .children(files),
                    ),
            )
            .children(self.error.clone().map(|e| div().text_color(p.danger).child(e)))
    }
}

// ---------------------------------------------------------------------------
// Working Copies

pub struct WorkingCopies {
    git: Entity<Git>,
    infos: Vec<SvnWorkingCopyInfo>,
    /// The copy whose depth is asked about before it is fixed.
    fixing: Option<usize>,
    loading: bool,
    error: Option<String>,
    task: Option<Task<()>>,
}

pub fn open_working_copies(git: Entity<Git>, window: &mut Window, cx: &mut App) -> Entity<WorkingCopies> {
    let view = cx.new(|cx| {
        let mut this = WorkingCopies { git, infos: Vec::new(), fixing: None, loading: false, error: None, task: None };
        this.load(cx);
        this
    });
    let body = view.clone();
    window.open_dialog(cx, move |d, _, _| {
        d.title(locale::text("Subversion Working Copies")).w(px(680.)).child(body.clone())
    });
    view
}

#[derive(Clone, Copy)]
enum CopyAction {
    Cleanup,
    Merge,
    Relocate,
    Update,
}

impl WorkingCopies {
    pub fn is_busy(&self) -> bool {
        self.loading
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn infos(&self) -> &[SvnWorkingCopyInfo] {
        &self.infos
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.fixing = None;
        let task = self.git.read(cx).backend().call_trusted(cx, move |host, w| async move {
            svn::svn_working_copy_info(&host, &w, RequestId::next(), None).await
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(infos) => (this.infos, this.error) = (infos, None),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Runs a command of the Subversion menu on copy `i`; this window makes way for its question or notice.
    fn run(&mut self, i: usize, action: CopyAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.infos.get(i).map(|w| PathBuf::from(&w.root)) else { return };
        let git = self.git.clone();
        window.defer(cx, move |window, cx| {
            window.close_dialog(cx);
            git.update(cx, |g, cx| match action {
                CopyAction::Cleanup => g.svn_cleanup(root, cx),
                CopyAction::Merge => g.ask_svn_merge(root, window, cx),
                CopyAction::Relocate => g.ask_svn_relocate(root, window, cx),
                CopyAction::Update => g.svn_update(vec![root], cx),
            });
        });
    }

    /// Checks copy `i` out in full, at the newest revision.
    pub fn fix_depth(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(root) = self.infos.get(i).map(|w| PathBuf::from(&w.root)) else { return };
        self.fixing = None;
        self.loading = true;
        cx.notify();
        let (git, this) = (self.git.clone(), cx.weak_entity());
        git.update(cx, |g, cx| {
            g.after_saving(
                move |g, cx| {
                    let task = g.backend.call_trusted(cx, move |host, w| async move {
                        let options = SvnUpdateOptions {
                            revision: Some("HEAD".into()),
                            depth: Some(SvnDepth::Infinity),
                            set_depth: true,
                            ignore_externals: false,
                        };
                        let (request, out) = (RequestId::next(), Channel::new(|_: String| {}));
                        let paths = vec![root.clone()];
                        svn::svn_update_options(&host, &w, Some(root), request, paths, options, out).await
                    });
                    cx.spawn(async move |git, cx| {
                        let result = task.await;
                        git.update(cx, |g, cx| g.refresh(cx)).ok();
                        this.update(cx, |this, cx| {
                            this.load(cx);
                            this.error = match result {
                                Ok(r) if r.conflicted > 0 => Some(locale::text("The update left conflicts").into()),
                                Ok(_) => None,
                                Err(e) => Some(e.message),
                            };
                        })
                        .ok();
                    })
                    .detach();
                },
                cx,
            )
        });
    }

    fn copy(&self, i: usize, p: &theme::Palette, cx: &mut Context<Self>) -> AnyElement {
        let info = &self.infos[i];
        let line = |name: &str, value: String| {
            div()
                .flex()
                .gap_2()
                .child(div().w(px(90.)).flex_none().text_color(p.fg_muted).child(locale::text(name)))
                .child(div().flex_1().min_w_0().child(value))
        };
        let known = |s: &str| if s.is_empty() { locale::text("unknown").to_string() } else { s.to_owned() };
        let is_root = self.git.read(cx).svn_roots().iter().any(|r| r.as_os_str() == info.root.as_str());
        let partial = is_root && !info.depth.is_empty() && info.depth != "infinity";
        let place = match (info.is_external, info.is_switched, info.is_wc_root) {
            (true, ..) => Some("External"),
            (_, true, _) => Some("Switched"),
            (_, _, true) => Some("Working copy root"),
            _ => None,
        };
        let button = |name: &'static str, label: &str, action: CopyAction, cx: &mut Context<Self>| {
            Button::new((name, i))
                .debug_selector(move || format!("{name}-{i}"))
                .small()
                .label(locale::text(label))
                .disabled(self.loading)
                .on_click(cx.listener(move |this, _, window, cx| this.run(i, action, window, cx)))
        };
        let revision = info.revision.map(|r| format!("r{r}"));
        div()
            .debug_selector(move || format!("svn-copy-{i}"))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(info.root.clone()))
                    .children(revision.map(|r| div().flex_none().text_color(p.fg_muted).child(r))),
            )
            .map(|d| match &info.error {
                Some(e) => d.child(div().text_color(p.danger).child(e.clone())),
                None => d
                    .child(line("URL:", info.url.clone()))
                    .child(line("Format:", known(info.format.as_deref().unwrap_or_default())))
                    .child(line("Depth:", known(&info.depth))),
            })
            .children(place.map(|t| div().text_color(p.fg_muted).child(locale::text(t))))
            .when(is_root && info.error.is_none(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .child(button("svn-copy-update", "Update", CopyAction::Update, cx))
                        .child(button("svn-copy-cleanup", "Cleanup", CopyAction::Cleanup, cx))
                        .child(button("svn-copy-merge", "Merge From\u{2026}", CopyAction::Merge, cx))
                        .child(button("svn-copy-relocate", "Relocate\u{2026}", CopyAction::Relocate, cx))
                        .when(partial && self.fixing != Some(i), |d| {
                            d.child(
                                Button::new(("svn-copy-fix", i))
                                    .debug_selector(move || format!("svn-copy-fix-{i}"))
                                    .small()
                                    .label(locale::text("Check Out in Full\u{2026}"))
                                    .disabled(self.loading)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.fixing = Some(i);
                                        cx.notify();
                                    })),
                            )
                        }),
                )
            })
            .when(self.fixing == Some(i), |d| {
                d.child(locale::text(
                    "All files and folders are checked out, and the working copy is updated to the newest revision.",
                ))
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(
                            Button::new("svn-copy-fix-now")
                                .debug_selector(|| "svn-copy-fix-now".into())
                                .small()
                                .primary()
                                .label(locale::text("Check Out in Full"))
                                .on_click(cx.listener(move |this, _, _, cx| this.fix_depth(i, cx))),
                        )
                        .child(Button::new("svn-copy-fix-cancel").small().label("Cancel").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.fixing = None;
                                cx.notify();
                            },
                        ))),
                )
            })
            .into_any_element()
    }
}

impl Render for WorkingCopies {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let copies: Vec<AnyElement> = (0..self.infos.len()).map(|i| self.copy(i, &p, cx)).collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .text_size(metrics::fs_ui())
            .child(
                div().flex().child(
                    Button::new("svn-copies-refresh")
                        .small()
                        .label("Refresh")
                        .disabled(self.loading)
                        .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
                ),
            )
            .child(
                framed("svn-copies", &p)
                    .max_h(px(420.))
                    .when(copies.is_empty(), |d| {
                        let text = if self.loading { "Loading\u{2026}" } else { "No Subversion working copies" };
                        d.child(hint(text, &p))
                    })
                    .children(copies),
            )
            .children(self.error.clone().map(|e| div().text_color(p.danger).child(e)))
    }
}

// ---------------------------------------------------------------------------
// Repository browser

/// `url` without the slashes at its end, unless they are part of its scheme.
fn normal_url(url: &str) -> String {
    let url = url.trim();
    let least = match url.find("://") {
        Some(_) if url.starts_with("file:///") => 8,
        Some(at) => at + 3,
        None => 0,
    };
    let end = url.trim_end_matches('/').len().max(least.min(url.len()));
    url[..end].to_owned()
}

/// The URL of `name` in the folder `base`.
fn join_url(base: &str, name: &str) -> String {
    let mut url = normal_url(base);
    for part in name.split('/').filter(|p| !p.is_empty()) {
        if !url.ends_with('/') {
            url.push('/');
        }
        for b in part.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => url.push(b as char),
                _ => url.push_str(&format!("%{b:02X}")),
            }
        }
    }
    url
}

fn parent_url(url: &str) -> String {
    let clean = normal_url(url);
    match clean.rfind('/') {
        Some(at) if clean.find("://").is_none_or(|s| at > s + 2) => clean[..at].to_owned(),
        _ => clean,
    }
}

/// `HEAD`, a number or `{2026-12-24}`; empty for the newest.
fn valid_revision(text: &str) -> bool {
    let dated = text.strip_prefix('{').and_then(|t| t.strip_suffix('}'));
    text.is_empty()
        || text.eq_ignore_ascii_case("head")
        || text.bytes().all(|b| b.is_ascii_digit())
        || dated.is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit() || b"-:TZ ".contains(&b)))
}

/// The entries of the menu of an item.
mod item {
    pub const CHECKOUT: usize = 0;
    pub const EXPORT: usize = 1;
    pub const COPY: usize = 2;
    pub const FOLDER: usize = 3;
    pub const DELETE: usize = 4;
    pub const COPY_URL: usize = 5;
    pub const REFRESH: usize = 6;
}

/// A change of the repository being written: what it asks for besides the message of its commit.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Change {
    Copy,
    Folder,
    Delete,
}

struct Form {
    change: Change,
    url: String,
    target: Entity<InputState>,
    message: Entity<InputState>,
}

/// One row of the tree.
#[derive(Clone)]
struct Shown {
    url: String,
    entry: SvnRemoteEntry,
    depth: usize,
}

#[derive(Default)]
struct Details {
    of: String,
    commits: Vec<ide_vcs::Commit>,
    text: Option<String>,
    error: Option<String>,
    loading: bool,
}

pub struct Browser {
    git: Entity<Git>,
    workspace: WeakEntity<Workspace>,
    url: Entity<InputState>,
    revision: Entity<InputState>,
    /// The folder at the top of the tree, and the revision it is shown at.
    root: Option<(String, Option<String>)>,
    folders: HashMap<String, Vec<SvnRemoteEntry>>,
    open: HashSet<String>,
    selected: Option<String>,
    details: Details,
    preview: bool,
    form: Option<Form>,
    menu: Option<(String, Point<Pixels>)>,
    /// Reads and writes on their way.
    pending: usize,
    /// Counts the times the tree was started anew: answers for an older one are dropped.
    epoch: u64,
    error: Option<String>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

/// Opens the browser at `url`, or empty for one to be typed.
pub fn open_browser(
    git: Entity<Git>,
    workspace: WeakEntity<Workspace>,
    url: Option<String>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Browser> {
    let view = cx.new(|cx| {
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("https://svn.example.com/project"));
        let revision = cx.new(|cx| InputState::new(window, cx).placeholder("HEAD"));
        let subscriptions = [&field, &revision]
            .map(|input| {
                cx.subscribe(input, |this: &mut Browser, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.browse(cx);
                    }
                })
            })
            .into();
        let mut this = Browser {
            git,
            workspace,
            url: field,
            revision,
            root: None,
            folders: HashMap::new(),
            open: HashSet::new(),
            selected: None,
            details: Details::default(),
            preview: false,
            form: None,
            menu: None,
            pending: 0,
            epoch: 0,
            error: None,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        if let Some(url) = url {
            this.url.update(cx, |s, cx| s.set_value(url, window, cx));
            this.browse(cx);
        }
        this
    });
    let body = view.clone();
    let focus = view.read(cx).url.clone();
    // Enter in a field reaches the dialog; it must not close it.
    window.open_dialog(cx, move |d, _, _| {
        d.title(locale::text("Browse Subversion Repository")).w(px(860.)).on_ok(|_, _, _| false).child(body.clone())
    });
    window.defer(cx, move |window, cx| focus.update(cx, |s, cx| s.focus(window, cx)));
    view
}

impl Browser {
    pub fn is_busy(&self) -> bool {
        self.pending > 0 || self.details.loading
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref().or(self.details.error.as_deref())
    }

    /// The names in the tree, from the top.
    pub fn names(&self) -> Vec<String> {
        self.rows().into_iter().map(|r| r.entry.name).collect()
    }

    pub fn commits(&self) -> &[ide_vcs::Commit] {
        &self.details.commits
    }

    pub fn text(&self) -> Option<&str> {
        self.details.text.as_deref()
    }

    /// Starts the tree at the typed URL and revision.
    pub fn browse(&mut self, cx: &mut Context<Self>) {
        let url = normal_url(&self.url.read(cx).value());
        let revision = self.revision.read(cx).value().trim().to_owned();
        self.error = None;
        cx.notify();
        if url.is_empty() {
            return;
        }
        if !valid_revision(&revision) {
            self.error = Some(locale::text("Enter HEAD, a revision number or {YYYY-MM-DD}").to_string());
            return;
        }
        self.epoch += 1;
        self.pending = 0;
        self.root = Some((url.clone(), Some(revision).filter(|r| !r.is_empty())));
        self.folders.clear();
        self.open = HashSet::from([url.clone()]);
        self.form = None;
        self.read(url.clone(), cx);
        self.select(url, cx);
    }

    fn at(&self) -> Option<String> {
        self.root.as_ref().and_then(|r| r.1.clone())
    }

    /// An older revision is shown: the repository cannot be changed there.
    fn historical(&self) -> bool {
        self.at().is_some_and(|r| !r.eq_ignore_ascii_case("head"))
    }

    fn read(&mut self, url: String, cx: &mut Context<Self>) {
        let (epoch, revision, of) = (self.epoch, self.at(), url.clone());
        self.pending += 1;
        let task = self.git.read(cx).backend().call(cx, move |host, w| async move {
            svn::svn_list_url(&host, &w, RequestId::next(), url, revision).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.epoch != epoch {
                    return;
                }
                this.pending = this.pending.saturating_sub(1);
                match result {
                    Ok(mut entries) => {
                        entries.sort_by_key(|e| (e.kind != "dir", e.name.to_lowercase()));
                        this.folders.insert(of, entries);
                    }
                    Err(e) => {
                        this.open.remove(&of);
                        this.error = Some(e.message);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn rows(&self) -> Vec<Shown> {
        fn below(this: &Browser, url: &str, depth: usize, out: &mut Vec<Shown>) {
            for entry in this.folders.get(url).into_iter().flatten() {
                let url = join_url(url, &entry.name);
                out.push(Shown { url: url.clone(), entry: entry.clone(), depth });
                if this.open.contains(&url) {
                    below(this, &url, depth + 1, out);
                }
            }
        }
        let mut out = Vec::new();
        if let Some((root, _)) = &self.root {
            below(self, root, 0, &mut out);
        }
        out
    }

    fn is_dir(&self, url: &str) -> bool {
        self.root.as_ref().is_some_and(|r| r.0 == url)
            || self.rows().iter().any(|r| r.url == url && r.entry.kind == "dir")
    }

    /// Opens or closes a folder of the tree.
    pub fn toggle(&mut self, url: &str, cx: &mut Context<Self>) {
        if self.open.remove(url) || !self.is_dir(url) {
            return cx.notify();
        }
        self.open.insert(url.to_owned());
        if !self.folders.contains_key(url) {
            self.read(url.to_owned(), cx);
        }
        cx.notify();
    }

    /// Selects an item and reads its history, or its text while Preview is shown.
    pub fn select(&mut self, url: String, cx: &mut Context<Self>) {
        self.selected = Some(url.clone());
        self.details = Details { of: url.clone(), loading: true, ..Details::default() };
        cx.notify();
        if self.preview && self.is_dir(&url) {
            self.details.loading = false;
            return;
        }
        let (revision, preview, epoch, of) = (self.at(), self.preview, self.epoch, url.clone());
        let task = self.git.read(cx).backend().call(cx, move |host, w| async move {
            let request = RequestId::next();
            Ok(if preview {
                (Vec::new(), Some(svn::svn_cat_url(&host, &w, request, url, revision).await?))
            } else {
                (svn::svn_remote_log(&host, &w, request, url, revision, Some(100)).await?, None)
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.epoch != epoch || this.details.of != of || this.preview != preview {
                    return;
                }
                this.details.loading = false;
                match result {
                    Ok((commits, text)) => (this.details.commits, this.details.text) = (commits, text),
                    Err(e) => this.details.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn show_preview(&mut self, on: bool, cx: &mut Context<Self>) {
        self.preview = on;
        if let Some(url) = self.selected.clone() {
            self.select(url, cx);
        }
        cx.notify();
    }

    /// Reads the folder `url` again, if the tree shows it.
    fn refresh(&mut self, url: &str, cx: &mut Context<Self>) {
        if self.folders.remove(url).is_some() {
            self.read(url.to_owned(), cx);
        }
    }

    /// Asks for what `change` of `url` needs, under the tree.
    pub fn ask(&mut self, change: Change, url: String, window: &mut Window, cx: &mut Context<Self>) {
        let start = if change == Change::Copy { url.clone() } else { String::new() };
        let message = match change {
            Change::Copy => "Create a branch or tag",
            Change::Folder => "Create a folder",
            Change::Delete => "Delete from the repository",
        };
        let target = cx.new(|cx| InputState::new(window, cx).default_value(start));
        let message = cx.new(|cx| InputState::new(window, cx).default_value(message));
        let first = if change == Change::Delete { &message } else { &target };
        first.update(cx, |s, cx| s.focus(window, cx));
        self.form = Some(Form { change, url, target, message });
        self.error = None;
        cx.notify();
    }

    pub fn fill_form(&mut self, target: &str, message: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.form else { return };
        form.target.update(cx, |s, cx| s.set_value(target.to_owned(), window, cx));
        form.message.update(cx, |s, cx| s.set_value(message.to_owned(), window, cx));
    }

    /// Commits the change of the form to the repository.
    pub fn commit(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_ref().filter(|_| self.pending == 0) else { return };
        let (change, url) = (form.change, form.url.clone());
        let target = form.target.read(cx).value().trim().to_owned();
        let message = form.message.read(cx).value().trim().to_owned();
        if message.is_empty() || change != Change::Delete && target.is_empty() || target == url {
            return;
        }
        let to = match change {
            Change::Copy => normal_url(&target),
            Change::Folder => join_url(&url, &target),
            Change::Delete => url.clone(),
        };
        let (of, epoch, made) = (url.clone(), self.epoch, to.clone());
        self.pending += 1;
        self.error = None;
        cx.notify();
        let task = self.git.read(cx).backend().call_trusted(cx, move |host, w| async move {
            let request = RequestId::next();
            match change {
                Change::Copy => svn::svn_remote_copy(&host, &w, request, url, to, None, message).await,
                Change::Folder => svn::svn_remote_mkdir(&host, &w, request, to, message).await,
                Change::Delete => svn::svn_remote_delete(&host, &w, request, to, message).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.epoch != epoch {
                    return;
                }
                this.pending = this.pending.saturating_sub(1);
                match result {
                    Ok(_) => {
                        this.form = None;
                        this.refresh(&parent_url(&made), cx);
                        if change == Change::Folder {
                            this.refresh(&of, cx);
                        }
                        if change == Change::Delete {
                            this.folders.retain(|url, _| *url != of && !url.starts_with(&format!("{of}/")));
                            this.selected = None;
                            this.details = Details::default();
                        }
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Writes `url` as plain files into a folder of its name in `parent`.
    pub fn export_to(&mut self, url: String, parent: PathBuf, cx: &mut Context<Self>) {
        let name = url.rsplit('/').next().unwrap_or_default().to_owned();
        let dest = parent.join(file_name(&name));
        let (revision, epoch, shown) = (self.at(), self.epoch, dest.display().to_string());
        self.pending += 1;
        self.error = None;
        cx.notify();
        let task = self.git.read(cx).backend().call(cx, move |host, w| async move {
            let out = Channel::new(|_: String| {});
            svn::svn_export(&host, &w, RequestId::next(), url, dest, revision, None, None, None, out).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.epoch == epoch {
                    this.pending = this.pending.saturating_sub(1);
                }
                match result {
                    Ok(()) => {
                        let text = locale::message("Exported to {path}", "path", &shown);
                        this.git.update(cx, |g, cx| g.done(text, cx));
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn run(&mut self, id: usize, url: String, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
        let folder = if self.is_dir(&url) { url.clone() } else { parent_url(&url) };
        match id {
            item::CHECKOUT => {
                let ws = self.workspace.clone();
                window.defer(cx, move |window, cx| {
                    window.close_dialog(cx);
                    ws.update(cx, |w, cx| {
                        let dialog = w.get_from_vcs(window, cx);
                        dialog.update(cx, |d, cx| d.check_out(&url, window, cx));
                    })
                    .ok();
                });
            }
            item::EXPORT => {
                let chosen = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some(locale::text("Export").to_string().into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = chosen.await
                        && let Some(parent) = paths.into_iter().next()
                    {
                        this.update(cx, |this, cx| this.export_to(url, parent, cx)).ok();
                    }
                })
                .detach();
            }
            item::COPY => self.ask(Change::Copy, url, window, cx),
            item::FOLDER => self.ask(Change::Folder, folder, window, cx),
            item::DELETE => self.ask(Change::Delete, url, window, cx),
            item::COPY_URL => cx.write_to_clipboard(ClipboardItem::new_string(url)),
            item::REFRESH => {
                self.error = None;
                self.refresh(&folder, cx);
                self.select(url, cx);
            }
            _ => {}
        }
    }

    fn open_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (url, at) = self.menu.clone()?;
        let writable = !self.historical() && self.pending == 0;
        let top = self.root.as_ref().is_some_and(|r| r.0 == url);
        let rows = [
            Row::item(item::CHECKOUT, "Check Out\u{2026}").when(self.is_dir(&url)),
            Row::item(item::EXPORT, "Export\u{2026}"),
            Row::Sep,
            Row::item(item::COPY, "Branch or Tag\u{2026}").when(writable),
            Row::item(item::FOLDER, "New Folder\u{2026}").when(writable),
            Row::item(item::DELETE, "Delete\u{2026}").when(writable && !top),
            Row::Sep,
            Row::item(item::COPY_URL, "Copy URL"),
            Row::item(item::REFRESH, "Refresh"),
        ];
        let (me, view) = (cx.entity().downgrade(), cx.entity().downgrade());
        let pick = move |id| -> ctxpop::Pick {
            let (me, url) = (me.clone(), url.clone());
            Box::new(move |_, window, cx| {
                me.update(cx, |t, cx| t.run(id, url.clone(), window, cx)).ok();
            })
        };
        let close = move |_: &mut Window, cx: &mut App| {
            view.update(cx, |t, cx| {
                t.menu = None;
                cx.notify();
            })
            .ok();
        };
        Some(ctxpop::menu("svn-browser-menu", at, &rows, pick, close, cx).into_any_element())
    }

    fn on_key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows();
        let at = rows.iter().position(|r| Some(&r.url) == self.selected.as_ref());
        let key = e.keystroke.key.as_str();
        if let Some(i) = stepped(key, at, rows.len()) {
            self.select(rows[i].url.clone(), cx);
        } else if let Some(row) = at.map(|i| &rows[i]) {
            let open = self.open.contains(&row.url);
            match key {
                "enter" | "space" => self.toggle(&row.url, cx),
                "right" if !open => self.toggle(&row.url, cx),
                "left" if open => self.toggle(&row.url, cx),
                "left" if row.depth > 0 => self.select(parent_url(&row.url), cx),
                _ => return,
            }
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn details(&self, p: &theme::Palette) -> AnyElement {
        let d = framed("svn-browser-details", p).flex_1();
        if self.details.loading {
            return d.child(hint("Loading\u{2026}", p)).into_any_element();
        }
        if let Some(e) = &self.details.error {
            return d.child(div().p_2().text_color(p.danger).child(e.clone())).into_any_element();
        }
        if self.preview {
            return match &self.details.text {
                None => d.child(hint("Select a file to see its text", p)),
                Some(text) => {
                    let lines = text.lines().take(PREVIEW_LINES).map(|l| {
                        let line = l.replace('\t', "    ");
                        div().whitespace_nowrap().child(if line.is_empty() { " ".to_owned() } else { line })
                    });
                    d.overflow_x_scroll().p_2().font_family(theme::CODE_FONT).children(lines)
                }
            }
            .into_any_element();
        }
        d.children(self.details.commits.iter().map(|c| {
            div().px_2().py_1().child(div().child(c.message.trim().to_owned())).child(
                div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(format!(
                    "{} \u{b7} {} \u{b7} {}",
                    c.short_id,
                    c.author,
                    crate::difftab::stamp(c.time_ms)
                )),
            )
        }))
        .into_any_element()
    }

    fn form(&self, p: &theme::Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let form = self.form.as_ref()?;
        let (title, asked, ok) = match form.change {
            Change::Copy => ("Branch or Tag of {url}", Some("Destination URL:"), "Create"),
            Change::Folder => ("New Folder in {url}", Some("Folder name:"), "Create"),
            Change::Delete => ("Delete {url} from the repository", None, "Delete"),
        };
        let field = |name: &str, id: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(130.)).flex_none().child(locale::text(name)))
                .child(div().flex_1().debug_selector(move || id.into()).child(Input::new(input).small()))
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border)
                .child(div().font_weight(FontWeight::SEMIBOLD).child(locale::message(title, "url", &form.url)))
                .children(asked.map(|name| field(name, "svn-change-target", &form.target)))
                .child(field("Commit message:", "svn-change-message", &form.message))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_1()
                        .child(Button::new("svn-change-cancel").small().label("Cancel").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.form = None;
                                cx.notify();
                            },
                        )))
                        .child(
                            Button::new("svn-change-ok")
                                .debug_selector(|| "svn-change-ok".into())
                                .small()
                                .map(|b| if form.change == Change::Delete { b.danger() } else { b.primary() })
                                .label(locale::text(ok))
                                .disabled(self.pending > 0)
                                .on_click(cx.listener(|this, _, _, cx| this.commit(cx))),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// How much of a file the preview draws.
const PREVIEW_LINES: usize = 2_000;

/// The file name an escaped last part of a URL stands for; never one that leaves the folder it is written to.
fn file_name(part: &str) -> String {
    let mut bytes = Vec::new();
    let raw = part.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        let hex = (raw[i] == b'%').then(|| part.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()));
        match hex.flatten() {
            Some(b) => {
                bytes.push(b);
                i += 3;
            }
            None => {
                bytes.push(raw[i]);
                i += 1;
            }
        }
    }
    let name = String::from_utf8_lossy(&bytes).replace(['/', '\\', ':'], "_");
    if matches!(name.as_str(), "" | "." | "..") { "export".into() } else { name }
}

impl Render for Browser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let tree = self.rows().into_iter().enumerate().map(|(i, r)| {
            let dir = r.entry.kind == "dir";
            let open = self.open.contains(&r.url);
            let on = self.selected.as_ref() == Some(&r.url);
            let (click, menu) = (r.url.clone(), r.url.clone());
            let toggle = r.url.clone();
            row(format!("svn-browser-{i}"), on, &p)
                .pl(px(8. + 16. * r.depth as f32))
                .child(
                    div()
                        .id(("svn-browser-toggle", i))
                        .debug_selector(move || format!("svn-browser-toggle-{i}"))
                        .size(px(16.))
                        .flex_none()
                        .when(dir, |d| {
                            d.child(crate::icons::icon(
                                if open { "chevron-down" } else { "chevron-right" },
                                px(16.),
                                cx,
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle(&toggle, cx);
                            }))
                        }),
                )
                .child(div().flex_1().min_w_0().truncate().child(r.entry.name.clone()))
                .children(r.entry.revision.map(|n| div().flex_none().text_color(p.fg_muted).child(format!("r{n}"))))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                        this.menu = Some((menu.clone(), e.position));
                        cx.notify();
                    }),
                )
                .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                    if e.click_count() == 2 {
                        this.toggle(&click, cx);
                    } else {
                        this.select(click.clone(), cx);
                    }
                }))
        });
        let tree: Vec<_> = tree.collect();
        let top = self.root.as_ref().map(|r| r.0.clone()).map(|url| {
            let (click, menu) = (url.clone(), url.clone());
            row("svn-browser-root".into(), self.selected.as_ref() == Some(&url), &p)
                .child(div().min_w_0().truncate().child(url))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                        this.menu = Some((menu.clone(), e.position));
                        cx.notify();
                    }),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.select(click.clone(), cx)))
        });
        let tab = |id: &'static str, label: &str, on: bool, preview: bool, cx: &mut Context<Self>| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .label(locale::text(label))
                .ghost()
                .selected(on)
                .on_click(cx.listener(move |this, _, _, cx| this.show_preview(preview, cx)))
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .text_size(metrics::fs_ui())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().debug_selector(|| "svn-browser-url".into()).child(Input::new(&self.url).small()),
                    )
                    .child(div().flex_none().child(locale::text("Revision:")))
                    .child(div().w(px(110.)).child(Input::new(&self.revision).small()))
                    .child(
                        Button::new("svn-browser-go")
                            .debug_selector(|| "svn-browser-go".into())
                            .small()
                            .primary()
                            .label(locale::text("Browse"))
                            .on_click(cx.listener(|this, _, _, cx| this.browse(cx))),
                    ),
            )
            .child(
                div()
                    .h(px(380.))
                    .flex()
                    .gap_2()
                    .child(
                        framed("svn-browser", &p)
                            .flex_1()
                            .track_focus(&self.focus)
                            .focus(|d| d.border_color(p.accent))
                            .on_key_down(cx.listener(Self::on_key))
                            .when(self.root.is_none(), |d| {
                                d.child(hint("Enter the URL of a repository or of a folder in it", &p))
                            })
                            .children(top)
                            .children(tree)
                            .when(self.pending > 0, |d| d.child(hint("Loading\u{2026}", &p))),
                    )
                    .child(
                        div()
                            .w(px(380.))
                            .flex_none()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .gap_1()
                                    .child(tab("svn-browser-history", "History", !self.preview, false, cx))
                                    .child(tab("svn-browser-preview", "Preview", self.preview, true, cx)),
                            )
                            .child(self.details(&p)),
                    ),
            )
            .children(self.form(&p, cx))
            .children(self.error.clone().map(|e| div().text_color(p.danger).child(e)))
            .children(self.open_menu(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn path(action: &str, path: &str, from: Option<&str>) -> SvnIncomingPath {
        SvnIncomingPath {
            action: action.into(),
            path: path.into(),
            local: None,
            kind: "file".into(),
            copy_from: from.map(str::to_owned),
            copy_from_revision: from.map(|_| 1),
        }
    }

    #[test]
    fn a_moved_file_is_one_row_compared_with_its_old_place() {
        let r = SvnIncomingRevision {
            root: "/wc".into(),
            revision: 5,
            author: "ann".into(),
            time_ms: 0.,
            message: String::new(),
            paths: vec![
                path("D", "/trunk/old.txt", None),
                path("A", "/trunk/new.txt", Some("/trunk/old.txt")),
                path("A", "/trunk/copy.txt", Some("/trunk/kept.txt")),
                path("A", "/branches/x", Some("/trunk")),
                path("M", "/branches/x/a.txt", None),
                path("M", "/trunk/b.txt", None),
            ],
        };
        let rows: Vec<_> = revision_changes(&r).into_iter().map(|(p, before)| (p.path, before)).collect();
        let expected = [
            ("/trunk/new.txt", Some("/trunk/old.txt")),
            ("/trunk/copy.txt", None),
            ("/branches/x", None),
            ("/branches/x/a.txt", Some("/trunk/a.txt")),
            ("/trunk/b.txt", Some("/trunk/b.txt")),
        ];
        assert_eq!(rows, expected.map(|(p, b)| (p.to_owned(), b.map(str::to_owned))));
    }

    #[test]
    fn urls_are_joined_escaped_and_cut() {
        assert_eq!(join_url("https://h/r/", "my file#1.txt"), "https://h/r/my%20file%231.txt");
        assert_eq!(parent_url("https://h/r/a%20b/"), "https://h/r");
        assert_eq!(parent_url("https://h"), "https://h");
        assert_eq!(normal_url(" file:/// "), "file:///");
        assert_eq!(file_name("a%20b"), "a b");
        assert_eq!(file_name("%2E%2E"), "export");
        assert_eq!(file_name("..%2Fetc"), ".._etc");
    }

    #[test]
    fn a_revision_is_a_number_head_or_a_date() {
        for good in ["", "12", "head", "{2026-12-24}"] {
            assert!(valid_revision(good), "{good}");
        }
        for bad in ["-1", "12:14", "{}", "{x}", "--config-dir"] {
            assert!(!valid_revision(bad), "{bad}");
        }
    }
}
