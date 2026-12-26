//! The branch widget of the title bar and the status bar.

use super::{Git, RepoState};
use crate::ctxpop;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_vcs::Branch;

/// The branch button of the title bar with its popup.
pub struct GitBar {
    git: Entity<Git>,
    open: bool,
    focus_pending: bool,
    /// The popup opens above the button (the status bar copy).
    up: bool,
    search: Entity<InputState>,
    menu: Option<(Branch, Point<Pixels>)>,
    /// Shown after the branch name (the GitLab pipeline of the branch).
    badge: Option<AnyView>,
    /// Rows other features add to the popup's actions, as (id, icon, label, run).
    extra: Vec<ExtraAction>,
    _subscriptions: Vec<Subscription>,
}

type Run = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

/// A row a feature adds to the popup: shown while `shown` answers true.
#[derive(Clone)]
pub struct ExtraAction {
    pub id: &'static str,
    pub icon: &'static str,
    pub label: &'static str,
    pub shown: std::rc::Rc<dyn Fn(&App) -> bool>,
    pub run: Run,
}

impl GitBar {
    pub fn new(git: Entity<Git>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(git, false, window, cx)
    }

    pub fn new_up(git: Entity<Git>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(git, true, window, cx)
    }

    fn build(git: Entity<Git>, up: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search branches"));
        let subscriptions = vec![
            cx.observe(&git, |_, _, cx| cx.notify()),
            cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];
        Self {
            git,
            open: false,
            focus_pending: false,
            up,
            search,
            menu: None,
            badge: None,
            extra: Vec::new(),
            _subscriptions: subscriptions,
        }
    }

    pub fn git(&self) -> &Entity<Git> {
        &self.git
    }

    pub fn set_badge(&mut self, badge: AnyView, cx: &mut Context<Self>) {
        self.badge = Some(badge);
        cx.notify();
    }

    pub fn add_action(&mut self, action: ExtraAction) {
        self.extra.push(action);
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        self.focus_pending = self.open;
        self.menu = None;
        cx.notify();
    }

    pub fn search(&self) -> &Entity<InputState> {
        &self.search
    }

    /// A click on the arrows of the title bar: the commits the upstream has (or lacks) in the log.
    fn show_sync(&mut self, incoming: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.git.update(cx, |g, cx| g.show_sync(incoming, window, cx));
    }

    pub fn checkout(&mut self, branch: String, cx: &mut Context<Self>) {
        self.open = false;
        self.git.update(cx, |g, cx| g.checkout(branch, cx));
        cx.notify();
    }
}

impl GitBar {
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            cx.notify();
        }
    }
}

impl Render for GitBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_pending) {
            self.search.update(cx, |n, cx| n.focus(window, cx));
        }
        self.git.update(cx, |g, cx| g.sync(cx));
        let action = |id: &'static str, icon: &'static str, label: &'static str, cx: &mut Context<Self>| {
            let git = self.git.clone();
            crate::titlebar::popup_row(id, Some(icon), label.to_owned(), None, cx)
                .debug_selector(move || id.to_owned())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open = false;
                    git.update(cx, |g, cx| g.popup_action(id, window, cx));
                    cx.notify();
                }))
        };
        let repositories = if self.open { self.git.read(cx).repository_labels() } else { Vec::new() };
        let actions: Vec<_> = if self.open {
            let extra: Vec<_> = self
                .extra
                .iter()
                .filter(|a| (a.shown)(cx))
                .map(|a| {
                    let (id, run) = (a.id, a.run.clone());
                    crate::titlebar::popup_row(id, Some(a.icon), a.label.to_owned(), None, cx)
                        .debug_selector(move || id.to_owned())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open = false;
                            cx.notify();
                            run(window, cx);
                        }))
                })
                .collect();
            let mut rows = vec![
                action("git-act-update", "git-pull", "Update Project\u{2026}", cx),
                action("git-act-commit", "commit", "Commit\u{2026}", cx),
                action("git-act-push", "git-push", "Push\u{2026}", cx),
                action("git-act-sync", "history", "Incoming and Outgoing Commits\u{2026}", cx),
                action("git-act-new", "plus", "New Branch\u{2026}", cx),
                action("git-act-rev", "branch", "Checkout Tag or Revision\u{2026}", cx),
            ];
            rows.extend(extra);
            let backend = self.git.read(cx).backend.clone();
            for (i, entry) in
                crate::plugins::ui::git_menu(crate::plugins::ui::GIT_BRANCHES, &backend, cx).into_iter().enumerate()
            {
                let icon = entry.icon.as_deref().filter(|i| crate::icons::known(i)).unwrap_or("plugin");
                let selector = format!("git-plugin-{}-{}", entry.plugin, entry.command);
                let row = crate::titlebar::popup_row(("git-plugin", i), Some(icon), entry.title.clone(), None, cx);
                rows.push(row.debug_selector(move || selector.clone()).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.open = false;
                        this.git.update(cx, |g, cx| g.run_plugin_entry(&entry, None, window, cx));
                        cx.notify();
                    },
                )));
            }
            if repositories.len() > 1 {
                rows.push(action("git-act-submodules", "refresh", "Update Submodules", cx));
            }
            rows
        } else {
            Vec::new()
        };
        let git = self.git.read(cx);
        if git.repo != RepoState::Repo {
            return div().into_any_element();
        }
        let info = git.info.clone().unwrap_or_default();
        let label = info.head.clone().unwrap_or_else(|| "detached HEAD".into());
        let (ahead, behind) = (info.ahead, info.behind);
        let needle = self.search.read(cx).value().to_lowercase();
        let shown: Vec<(usize, &Branch)> = if self.open {
            let mut all: Vec<_> =
                git.branches.iter().enumerate().filter(|(_, b)| b.name.to_lowercase().contains(&needle)).collect();
            // The current branch first, then the favorites, as the web's popup.
            all.sort_by_key(|(_, b)| {
                (
                    if b.current {
                        0
                    } else if git.is_favorite(b) {
                        1
                    } else {
                        2
                    },
                    b.name.to_lowercase(),
                )
            });
            all
        } else {
            Vec::new()
        };
        let branches: Vec<_> = shown
            .iter()
            .map(|&(i, b)| {
                let (name, menu_branch) = (b.name.clone(), b.clone());
                let icon = if b.current { "current-branch-label" } else { "branch-label" };
                let row = crate::titlebar::popup_row(
                    ("branch", i),
                    Some(icon),
                    b.name.clone(),
                    git.is_favorite(b).then(|| "\u{2605}".to_owned()),
                    cx,
                );
                let (left, right) = (menu_branch.clone(), menu_branch);
                let arrow = format!("git-branch-arrow-{name}");
                let row = row
                    .child(
                        div()
                            .text_color(crate::theme::palette(cx).fg_muted)
                            .debug_selector(move || arrow.clone())
                            .child("\u{203A}"),
                    )
                    .debug_selector(move || format!("git-branch-row-{name}"))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.menu = Some((right.clone(), e.position));
                            cx.notify();
                        }),
                    )
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                        this.menu = Some((left.clone(), e.position()));
                        cx.notify();
                    }));
                if b.current { row.font_weight(FontWeight::SEMIBOLD) } else { row }
            })
            .collect();
        let (local, remote): (Vec<_>, Vec<_>) =
            branches.into_iter().zip(shown.iter().map(|(_, b)| *b)).partition(|(_, b)| !b.remote);
        let p = *crate::theme::palette(cx);
        let menu = self.menu.as_ref().map(|(b, at)| {
            let rows = git.branch_rows(b, cx);
            let (me, b) = (cx.entity().downgrade(), b.clone());
            let close = {
                let me = me.clone();
                move |_: &mut Window, cx: &mut App| {
                    me.update(cx, |t, cx| {
                        t.menu = None;
                        cx.notify();
                    })
                    .ok();
                }
            };
            let pick = move |id| -> ctxpop::Pick {
                let (me, b) = (me.clone(), b.clone());
                Box::new(move |_, window, cx| {
                    me.update(cx, |t, cx| {
                        t.menu = None;
                        t.open = false;
                        t.git.update(cx, |g, cx| g.branch_action(b.clone(), id, window, cx));
                        cx.notify();
                    })
                    .ok();
                })
            };
            ctxpop::menu("git-popup-branch-menu", *at, &rows, pick, close, cx).into_any_element()
        });
        let section = |title: &'static str| {
            div().px_2().pt_1().text_size(crate::theme::metrics::fs_small()).text_color(p.fg_muted).child(title)
        };
        // Submodules and nested repositories: each with the branch or commit it is on.
        let repositories: Vec<_> = if repositories.len() > 1 {
            repositories
                .into_iter()
                .enumerate()
                .map(|(i, (name, head))| {
                    crate::titlebar::popup_row(("git-repo", i), Some("folder"), name, Some(head), cx)
                        .debug_selector(move || format!("git-repo-row-{i}"))
                })
                .collect()
        } else {
            Vec::new()
        };
        div()
            .relative()
            .child(
                div()
                    .id("git-branch")
                    .h(crate::theme::metrics::toolbar_widget())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .rounded(crate::theme::metrics::toolbar_button_radius())
                    .cursor_pointer()
                    .when(self.open, |d| d.bg(p.toolbar_hover))
                    .hover(|d| d.bg(p.toolbar_hover))
                    .child(crate::icons::icon("branch", crate::theme::metrics::ICON, cx))
                    .child(div().child(label))
                    .children(self.badge.clone())
                    .when(behind > 0, |d| {
                        d.child(
                            sync_mark("git-incoming", "vcs-incoming", p.accent, behind, "incoming", cx)
                                .on_click(cx.listener(|this, _, window, cx| this.show_sync(true, window, cx))),
                        )
                    })
                    .when(ahead > 0, |d| {
                        d.child(
                            sync_mark("git-outgoing", "vcs-outgoing", p.success, ahead, "outgoing", cx)
                                .on_click(cx.listener(|this, _, window, cx| this.show_sync(false, window, cx))),
                        )
                    })
                    .child(crate::icons::icon_tinted("chevron-down", px(12.), Some(p.fg_muted), cx))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
            )
            .when(self.open, |d| {
                d.child(deferred(
                    crate::titlebar::popup_frame("git-branch-popup", self.up, px(260.), cx)
                        .key_context("BranchPopup")
                        // The menu of a branch hangs outside the popup: a press on it is not a press away.
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            if this.menu.is_none() {
                                this.close(cx)
                            }
                        }))
                        .on_action(cx.listener(|this, _: &gpui_kit::component::input::Escape, _, cx| this.close(cx)))
                        .child(div().p_1().child(Input::new(&self.search)))
                        .children(actions)
                        .child(crate::titlebar::popup_rule(cx))
                        .when(!repositories.is_empty(), |d| d.child(section("Repositories")).children(repositories))
                        .child(section("Local"))
                        .children(local.into_iter().map(|(b, _)| b))
                        .child(section("Remote"))
                        .children(remote.into_iter().map(|(b, _)| b))
                        .children(menu),
                ))
            })
            .into_any_element()
    }
}

fn sync_mark(id: &'static str, icon: &str, tint: Hsla, n: u32, word: &str, cx: &App) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex_none()
        .tooltip(crate::theme::tooltip(format!("{n} {word} commits")))
        .child(crate::icons::icon_tinted(icon, px(12.), Some(tint), cx))
}
