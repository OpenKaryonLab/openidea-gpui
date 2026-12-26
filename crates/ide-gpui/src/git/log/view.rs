//! The parts of the log beside its table: what the panes remember, the Select… popup of the Branch and User filters, the
//! branches that contain the shown commit, and the selection of its files.

use super::super::branchmenu;
use super::*;
use gpui_kit::component::checkbox::Checkbox;
use std::collections::BTreeSet;

actions!(git_log, [CopyFiles]);

/// Containing branches shown before "Show all".
const FOLDED: usize = 5;

/// How the panes of the log are shown, for every project.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ViewOptions {
    /// The Branches pane groups the names into folders by their `/`.
    pub group_by_directory: bool,
    /// One click on a branch filters the log; without it a click selects and a double click filters.
    pub click_filters: bool,
    /// Containing branches: the last committed first, not by name.
    pub containing_by_date: bool,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self { group_by_directory: true, click_filters: true, containing_by_date: false }
    }
}

impl ViewOptions {
    fn file(git: &Git) -> std::path::PathBuf {
        git.backend.dirs.data.join("git-log-view.json")
    }

    pub(super) fn load(git: &Git) -> Self {
        std::fs::read(Self::file(git)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn save(&self, git: &Git) {
        let file = Self::file(git);
        if let Err(e) = std::fs::write(&file, serde_json::to_vec(self).unwrap_or_default()) {
            tracing::warn!("git log view {}: {e}", file.display());
        }
    }
}

/// The popup of Select…: a filter field, a check per known name and a field for others.
pub(super) struct Chooser {
    kind: FilterKind,
    at: Point<Pixels>,
    options: Vec<String>,
    checked: HashSet<String>,
    find: Entity<InputState>,
    other: Entity<InputState>,
    back: Option<FocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl Chooser {
    fn shown(&self, cx: &App) -> Vec<String> {
        let wanted = self.find.read(cx).value().trim().to_lowercase();
        self.options.iter().filter(|o| o.to_lowercase().contains(&wanted)).cloned().collect()
    }

    /// The checked names in the order of the list, then those typed into the other field.
    fn names(&self, cx: &App) -> Vec<String> {
        let other = self.other.read(cx).value().to_string();
        let typed = other.split(',').map(str::trim).filter(|n| !n.is_empty()).map(str::to_owned);
        let mut names: Vec<String> = Vec::new();
        for name in self.options.iter().filter(|o| self.checked.contains(*o)).cloned().chain(typed) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }
}

/// The selected rows of the changed files; they belong to one commit.
#[derive(Default)]
pub(super) struct FilePicks {
    commit: String,
    rows: BTreeSet<usize>,
    anchor: usize,
}

impl LogPanel {
    pub fn view_options(&self) -> &ViewOptions {
        &self.view
    }

    pub(super) fn set_view(&mut self, edit: impl FnOnce(&mut ViewOptions), cx: &mut Context<Self>) {
        edit(&mut self.view);
        self.view.save(self.git.read(cx));
        cx.notify();
    }

    /// A click on a branch, or on HEAD, of the Branches pane.
    pub(super) fn click_branch(&mut self, name: String, e: &ClickEvent, cx: &mut Context<Self>) {
        let m = e.modifiers();
        if m.platform || m.control {
            if self.branch_picks.is_empty() {
                self.branch_picks = self.git.read(cx).filter.branches();
            }
            match self.branch_picks.iter().position(|p| *p == name) {
                Some(i) => {
                    self.branch_picks.remove(i);
                }
                None => self.branch_picks.push(name),
            }
        } else if self.view.click_filters || e.click_count() == 2 {
            self.branch_picks.clear();
            let on = self.git.read(cx).filter.branches() == [name.clone()];
            self.set_filter(|f| f.set_branches(if on { Vec::new() } else { vec![name] }), cx);
        } else {
            self.branch_picks = vec![name];
        }
        cx.notify();
    }

    /// The picked branches as the repository knows them; HEAD is not one.
    fn picked_branches(&self, cx: &App) -> Vec<Branch> {
        let known = &self.git.read(cx).branches;
        self.branch_picks.iter().filter_map(|name| known.iter().find(|b| b.name == *name)).cloned().collect()
    }

    /// Only what acts on the whole selection, never the entries of a single branch.
    pub(super) fn picked_branch_rows(&self, cx: &App) -> Vec<Row> {
        let (two, picked) = (self.branch_picks.len() == 2, self.picked_branches(cx));
        let local = picked.iter().filter(|b| !b.remote);
        let mut rows = vec![
            Row::item(branchmenu::COMPARE, "Compare Branches").when(two),
            Row::item(branchmenu::FILE_DIFF, "Show File Differences").when(two),
            Row::Sep,
        ];
        if local.clone().count() > 1 {
            let tracked = local.clone().any(|b| b.upstream.is_some());
            rows.extend([Row::item(branchmenu::UPDATE, "Update Selected").when(tracked), Row::Sep]);
        }
        let deletable = picked.len() == self.branch_picks.len() && picked.iter().all(|b| !b.remote && !b.current);
        rows.extend([
            Row::item(branchmenu::COPY_NAME, "Copy Branch Name").when(!picked.is_empty()),
            Row::Sep,
            Row::item(branchmenu::DELETE, "Delete\u{2026}").when(deletable),
        ]);
        rows
    }

    /// An entry of the menu of several picked branches.
    pub fn run_picked_branches(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let picked = self.picked_branches(cx);
        let names = |keep: &dyn Fn(&Branch) -> bool| -> Vec<String> {
            picked.iter().filter(|b| keep(b)).map(|b| b.name.clone()).collect()
        };
        match (id, self.branch_picks.as_slice()) {
            (branchmenu::COMPARE, [first, second]) => {
                let (first, second) = (first.clone(), second.clone());
                self.git.update(cx, |g, cx| {
                    g.filter.set_branches(Vec::new());
                    g.compare_branches(second, first, window, cx)
                });
            }
            (branchmenu::FILE_DIFF, [first, second]) => {
                let (first, second) = (first.clone(), second.clone());
                self.git.update(cx, |g, cx| g.show_file_differences(second, first, cx));
            }
            (branchmenu::UPDATE, _) => {
                let tracked = names(&|b| !b.remote && b.upstream.is_some());
                self.git.update(cx, |g, cx| g.update_branches(tracked, cx));
            }
            (branchmenu::DELETE, _) => {
                let local = names(&|b| !b.remote && !b.current);
                self.git.update(cx, |g, cx| g.confirm_delete_branches(local, window, cx));
            }
            (branchmenu::COPY_NAME, _) => {
                cx.write_to_clipboard(ClipboardItem::new_string(names(&|_| true).join("\n")));
            }
            _ => {}
        }
        cx.notify();
    }

    pub fn open_chooser(&mut self, user: bool, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let kind = if user { FilterKind::User } else { FilterKind::Branch };
        if user {
            self.git.update(cx, |g, cx| g.want_users(cx));
        }
        let options = self.filter_options(kind, cx);
        let filter = &self.git.read(cx).filter;
        let now = if user { filter.authors() } else { filter.branches() };
        let (known, others): (Vec<String>, Vec<String>) = now.into_iter().partition(|n| options.contains(n));
        let field = |hint: &str, value: String, window: &mut Window, cx: &mut Context<Self>| {
            let hint = crate::locale::text(hint);
            cx.new(|cx| InputState::new(window, cx).placeholder(hint).default_value(value))
        };
        let find = field("Filter", String::new(), window, cx);
        let hint = if user { "Other names or emails, comma-separated" } else { "Other branches, comma-separated" };
        let other = field(hint, others.join(", "), window, cx);
        let subscriptions = [&find, &other]
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.accept_chooser(window, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                })
            })
            .into();
        let back = window.focused(cx);
        find.update(cx, |i, cx| i.focus(window, cx));
        self.chooser = Some(Chooser {
            kind,
            at,
            options,
            checked: known.into_iter().collect(),
            find,
            other,
            back,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    /// The fields of the open Select… popup: the filter of its list and the other names.
    pub fn chooser_inputs(&self) -> Option<(&Entity<InputState>, &Entity<InputState>)> {
        self.chooser.as_ref().map(|c| (&c.find, &c.other))
    }

    fn accept_chooser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chooser) = &self.chooser else { return };
        let (kind, names) = (chooser.kind, chooser.names(cx));
        self.close_chooser(window, cx);
        self.set_filter(|f| if kind == FilterKind::User { f.set_authors(names) } else { f.set_branches(names) }, cx);
    }

    fn close_chooser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(back) = self.chooser.take().and_then(|c| c.back) {
            window.focus(&back, cx);
        }
        cx.notify();
    }

    pub(super) fn chooser(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chooser = self.chooser.as_ref()?;
        let p = *theme::palette(cx);
        let shown = Rc::new(chooser.shown(cx));
        let count = shown.len();
        let list = uniform_list(
            "git-choose-rows",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| {
                        let name = shown[i].clone();
                        let on = this.chooser.as_ref().is_some_and(|c| c.checked.contains(&name));
                        let me = cx.entity().downgrade();
                        div()
                            .h(px(24.))
                            .w_full()
                            .flex()
                            .items_center()
                            .debug_selector(move || format!("git-choose-{i}"))
                            .child(
                                Checkbox::new(SharedString::from(format!("git-choose-{name}")))
                                    .w_full()
                                    .label(name.clone())
                                    .checked(on)
                                    .on_click(move |on: &bool, window, cx| {
                                        me.update(cx, |t, cx| {
                                            if let Some(c) = &mut t.chooser {
                                                // Enter in the field accepts what is ticked.
                                                c.find.update(cx, |i, cx| i.focus(window, cx));
                                                if *on {
                                                    c.checked.insert(name.clone());
                                                } else {
                                                    c.checked.remove(&name);
                                                }
                                            }
                                            cx.notify();
                                        })
                                        .ok();
                                    }),
                            )
                            .into_any_element()
                    })
                    .collect()
            }),
        )
        .h(px(24. * count.clamp(1, 10) as f32));
        let body = ctxpop::frame(
            vec![
                Input::new(&chooser.find).small().into_any_element(),
                if count == 0 {
                    div()
                        .h(px(24.))
                        .text_color(p.fg_muted)
                        .child(crate::locale::text("Nothing found"))
                        .into_any_element()
                } else {
                    list.into_any_element()
                },
                Input::new(&chooser.other).small().into_any_element(),
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        div().debug_selector(|| "git-choose-cancel".to_owned()).child(
                            Button::new("git-choose-cancel")
                                .small()
                                .label(crate::locale::text("Cancel"))
                                .on_click(cx.listener(|this, _, window, cx| this.close_chooser(window, cx))),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "git-choose-ok".to_owned()).child(
                            Button::new("git-choose-ok")
                                .small()
                                .primary()
                                .label(crate::locale::text("OK"))
                                .on_click(cx.listener(|this, _, window, cx| this.accept_chooser(window, cx))),
                        ),
                    )
                    .into_any_element(),
            ],
            cx,
        )
        .debug_selector(|| "git-choose".to_owned())
        .w(px(300.))
        .p_2()
        .gap_2()
        .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_chooser(window, cx)))
        .on_action(
            cx.listener(|this, _: &gpui_kit::component::input::Escape, window, cx| this.close_chooser(window, cx)),
        )
        .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
            if e.keystroke.key == "escape" {
                cx.stop_propagation();
                this.close_chooser(window, cx);
            }
        }));
        Some(
            deferred(anchored().position(chooser.at).snap_to_window_with_margin(px(8.)).child(body))
                .with_priority(2)
                .into_any_element(),
        )
    }

    /// The branches that contain the shown commit, in the order of the pane; `None` until they are known.
    pub fn containing_branches(&self, cx: &App) -> Option<Vec<String>> {
        let git = self.git.read(cx);
        let mut names = git.containing.clone()?;
        names.sort_by_key(|n| n.to_lowercase());
        if self.view.containing_by_date {
            let when = |n: &String| git.branches.iter().find(|b| b.name == *n).map_or(0., |b| b.last_commit_ms);
            names.sort_by(|a, b| when(b).total_cmp(&when(a)));
        }
        Some(names)
    }

    /// Selects the tip of `name`, or filters the log by the branch when its tip is not among the loaded commits.
    pub fn go_to_branch(&mut self, name: String, cx: &mut Context<Self>) {
        let git = self.git.read(cx);
        let tip = git.branches.iter().find(|b| b.name == name).map(|b| b.commit.clone());
        match tip.and_then(|tip| git.log.iter().position(|c| c.id == tip).map(|row| (row, tip))) {
            Some((row, tip)) => {
                self.picks.clear();
                self.scroll.scroll_to_item(row, ScrollStrategy::Center);
                self.git.update(cx, |g, cx| g.show_commit(tip, cx));
            }
            None => self.set_filter(|f| f.set_branches(vec![name]), cx),
        }
        cx.notify();
    }

    pub(super) fn containing(&self, commit: &str, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let title = crate::locale::text("Containing branches");
        let line = div().flex().flex_row().items_center().gap(px(4.)).text_color(p.fg_secondary);
        let Some(names) = self.containing_branches(cx) else {
            return line.child(format!("{title}: \u{2026}"));
        };
        if names.is_empty() {
            return line.child(format!("{title}: {}", crate::locale::text("None")));
        }
        let (count, all) = (names.len(), self.containing_open.as_deref() == Some(commit));
        let commit = commit.to_owned();
        let shown = if all { count } else { count.min(FOLDED) };
        let mut rows = names.into_iter().take(shown).enumerate().map(|(i, name)| {
            let (go, copy) = (name.clone(), name.clone());
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .id(("git-containing", i))
                        .debug_selector(move || format!("git-containing-{i}"))
                        .min_w_0()
                        .truncate()
                        .cursor_pointer()
                        .text_color(p.link)
                        .hover(|d| d.underline())
                        .child(name)
                        .on_click(cx.listener(move |this, _, _, cx| this.go_to_branch(go.clone(), cx))),
                )
                .child(
                    crate::find::icon_button(
                        "git-containing-copy",
                        "copy",
                        crate::locale::text("Copy Branch Name").into(),
                        false,
                        cx,
                    )
                    .id(("git-containing-copy", i))
                    .debug_selector(move || format!("git-containing-copy-{i}"))
                    .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))),
                )
        });
        if count == 1 {
            return line.child(div().flex_none().child(format!("{title}:"))).children(rows.next());
        }
        div()
            .flex_none()
            .child(
                line.child(format!("{title} ({count}):"))
                    .when(count > 1, |d| {
                        d.child(
                            crate::find::icon_button(
                                "git-containing-sort",
                                "more",
                                crate::locale::text("Sort Containing Branches").into(),
                                false,
                                cx,
                            )
                            .debug_selector(|| "git-containing-sort".to_owned())
                            .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                                this.menu = Some(Menu::Containing(e.position()));
                                cx.notify();
                            })),
                        )
                    })
                    .when(count > FOLDED, |d| {
                        d.child(
                            div()
                                .id("git-containing-all")
                                .debug_selector(|| "git-containing-all".to_owned())
                                .cursor_pointer()
                                .text_color(p.link)
                                .child(crate::locale::text(if all { "Show less" } else { "Show all" }))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.containing_open = (!all).then(|| commit.clone());
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(div().id("git-containing-list").max_h(px(120.)).overflow_y_scroll().flex().flex_col().children(rows))
    }

    pub(super) fn file_picked(&self, commit: &str, row: usize) -> bool {
        self.file_picks.commit == commit && self.file_picks.rows.contains(&row)
    }

    /// A click on a row of the changed files: alone, a range with shift, or one more with cmd/ctrl.
    pub(super) fn pick_file(
        &mut self,
        commit: &str,
        row: usize,
        m: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picks = &mut self.file_picks;
        if picks.commit != commit {
            *picks = FilePicks { commit: commit.to_owned(), rows: BTreeSet::new(), anchor: row };
        }
        if m.shift {
            picks.rows = (picks.anchor.min(row)..=picks.anchor.max(row)).collect();
        } else if m.platform || m.control {
            if !picks.rows.remove(&row) {
                picks.rows.insert(row);
            }
            picks.anchor = row;
        } else {
            picks.rows = BTreeSet::from([row]);
            picks.anchor = row;
        }
        window.focus(&self.files_focus, cx);
        cx.notify();
    }

    /// The names of the selected rows, one per line in the order of the list: a file's name, a folder's path.
    pub(super) fn copy_files(&self, commit: &str, names: &[String], cx: &mut App) {
        let picked: Vec<&str> =
            names.iter().enumerate().filter(|(i, _)| self.file_picked(commit, *i)).map(|(_, n)| n.as_str()).collect();
        if !picked.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(picked.join("\n")));
        }
    }
}
