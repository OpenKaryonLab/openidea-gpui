//! The Push dialog (commits that go out, target, options) and the Update dialog (merge or rebase).

use super::{Git, PushOptions, PushPlan};
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_vcs::PushTags;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Push,
    Update,
}

pub struct SyncDialog {
    git: Entity<Git>,
    mode: Option<Mode>,
    plan: Option<PushPlan>,
    error: Option<String>,
    tags: bool,
    /// Push tags: all tags instead of those of the current branch.
    all_tags: bool,
    /// The remote picked in the dialog (`None`: the planned one).
    remote: Option<String>,
    hooks: bool,
    force: bool,
    rebase: bool,
    target: Entity<InputState>,
    focus: FocusHandle,
    generation: u64,
    counting: bool,
    task: Option<Task<()>>,
}

impl SyncDialog {
    pub fn new(git: Entity<Git>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let target = cx.new(|cx| InputState::new(window, cx).placeholder(crate::locale::text("Branch on the remote")));
        Self {
            git,
            mode: None,
            plan: None,
            error: None,
            tags: false,
            all_tags: false,
            remote: None,
            hooks: true,
            force: false,
            rebase: false,
            target,
            focus: cx.focus_handle(),
            generation: 0,
            counting: false,
            task: None,
        }
    }

    pub fn mode(&self) -> Option<Mode> {
        self.mode
    }

    pub fn plan(&self) -> Option<&PushPlan> {
        self.plan.as_ref()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn target(&self) -> &Entity<InputState> {
        &self.target
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.mode = None;
        self.generation += 1;
        cx.notify();
    }

    pub fn open_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = Some(Mode::Push);
        (self.plan, self.error, self.counting) = (None, None, false);
        (self.tags, self.all_tags, self.hooks, self.force, self.remote) = (false, false, true, false, None);
        self.generation += 1;
        let generation = self.generation;
        let read = self.git.read(cx).push_plan(cx);
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            this.update_in(cx, |this, window, cx| {
                if generation != this.generation {
                    return;
                }
                match result {
                    Ok(plan) => {
                        this.target.update(cx, |t, cx| t.set_value(plan.target.clone(), window, cx));
                        this.plan = Some(plan);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub fn open_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = Some(Mode::Update);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub fn set_options(&mut self, tags: bool, hooks: bool, force: bool, rebase: bool, cx: &mut Context<Self>) {
        (self.tags, self.hooks, self.force, self.rebase) = (tags, hooks, force, rebase);
        cx.notify();
    }

    /// Push tags: all of them (`true`) or those of the current branch.
    pub fn set_all_tags(&mut self, all: bool, cx: &mut Context<Self>) {
        self.all_tags = all;
        cx.notify();
    }

    pub fn set_remote(&mut self, remote: String, cx: &mut Context<Self>) {
        self.remote = Some(remote.clone());
        let Some(plan) = &self.plan else { return cx.notify() };
        let target = self.target.read(cx).value().trim().to_owned();
        let target = if target.is_empty() { plan.target.clone() } else { target };
        self.generation += 1;
        let generation = self.generation;
        self.counting = true;
        let read = self.git.read(cx).outgoing(remote, target, cx);
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                if generation != this.generation {
                    return;
                }
                this.counting = false;
                match (result, this.plan.as_mut()) {
                    (Ok(commits), Some(plan)) => plan.commits = commits,
                    (Err(e), _) => this.error = Some(e.message),
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub fn counting(&self) -> bool {
        self.counting
    }

    /// The remote the push goes to.
    pub fn remote(&self) -> Option<&str> {
        self.remote.as_deref().or(self.plan.as_ref().map(|p| p.remote.as_str()))
    }

    /// Pushes with the chosen options and closes.
    pub fn run_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plan) = self.plan.clone().filter(|_| !self.counting) else { return };
        let target = self.target.read(cx).value().trim().to_owned();
        let options = PushOptions {
            tags: self.tags.then_some(if self.all_tags { PushTags::All } else { PushTags::CurrentBranch }),
            remote: self.remote.clone().filter(|r| *r != plan.remote),
            no_verify: !self.hooks,
            force_with_lease: self.force && !self.protected_target(cx),
            target: (!target.is_empty() && target != plan.target).then_some(target),
        };
        if !options.force_with_lease {
            return self.push_now(plan, options, cx);
        }
        let remote = options.remote.as_deref().unwrap_or(&plan.remote);
        let (dialog, to) = (cx.entity(), format!("{remote}/{}", options.target.as_deref().unwrap_or(&plan.target)));
        let prompt = Prompt {
            title: "Force Push".into(),
            body: crate::locale::message(
                "You're going to force push to '{to}'. It may overwrite commits at the remote. Are you sure you want to proceed?",
                "to",
                &to,
            ),
            input: None,
            choices: vec![
                Choice::new("Force Push", move |_, _, cx| dialog.update(cx, |d, cx| d.push_now(plan, options, cx)))
                    .danger(),
                Choice::cancel(),
            ],
        };
        self.git.update(cx, |g, cx| g.ask(prompt, window, cx));
    }

    /// The web offers no force push to a protected branch.
    fn protected_target(&self, cx: &App) -> bool {
        let Some(plan) = &self.plan else { return false };
        let target = self.target.read(cx).value().trim().to_owned();
        let target = if target.is_empty() { plan.target.as_str() } else { target.as_str() };
        super::rewrite::is_protected(&plan.protected, target)
    }

    fn push_now(&mut self, plan: PushPlan, options: PushOptions, cx: &mut Context<Self>) {
        self.git.update(cx, |g, cx| g.push_with(plan, options, cx));
        self.close(cx);
    }

    pub fn force(&self) -> bool {
        self.force
    }

    pub fn run_update(&mut self, cx: &mut Context<Self>) {
        let rebase = self.rebase;
        self.git.update(cx, |g, cx| g.pull_with(rebase, cx));
        self.close(cx);
    }

    fn check(
        &self,
        id: &'static str,
        label: &'static str,
        on: bool,
        cx: &mut Context<Self>,
        set: fn(&mut Self, bool),
        disabled: bool,
    ) -> impl IntoElement {
        div().debug_selector(move || id.to_owned()).child(
            Checkbox::new(id).label(crate::locale::text(label)).checked(on).disabled(disabled).on_click(cx.listener(
                move |this, value: &bool, _, cx| {
                    set(this, *value);
                    cx.notify();
                },
            )),
        )
    }
}

impl Focusable for SyncDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SyncDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(mode) = self.mode else { return div().into_any_element() };
        let p = *theme::palette(cx);
        let busy = self.git.read(cx).busy.is_some();
        let body = match mode {
            Mode::Push => {
                let commits: Vec<_> = self
                    .plan
                    .iter()
                    .flat_map(|plan| plan.commits.iter().enumerate())
                    .map(|(i, c)| {
                        div()
                            .debug_selector(move || format!("push-dialog-commit-{i}"))
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(
                                div().w(px(64.)).text_color(p.fg_muted).child(c.id.chars().take(7).collect::<String>()),
                            )
                            .child(div().flex_1().truncate().child(c.summary.clone()))
                            .child(div().text_color(p.fg_muted).child(c.author.clone()))
                    })
                    .collect();
                let protected = self.protected_target(cx);
                let title = match (&self.plan, self.remote()) {
                    (Some(plan), Some(remote)) => crate::locale::messages(
                        "Push {count} commit(s) to {remote}",
                        &[("count", &plan.commits.len().to_string()), ("remote", remote)],
                    ),
                    _ => crate::locale::text("Push").to_string(),
                };
                let remotes = self.plan.as_ref().map(|p| p.remotes.clone()).unwrap_or_default();
                let picked = self.remote().and_then(|r| remotes.iter().position(|x| x == r));
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.fg_strong).child(title))
                    .children(self.error.clone().map(|e| div().text_color(p.danger).child(e)))
                    .child(
                        div()
                            .id("push-dialog-commits")
                            .h(px(160.))
                            .overflow_y_scroll()
                            .border_1()
                            .border_color(p.border_popup)
                            .rounded(metrics::control_radius())
                            .p_1()
                            .children(commits),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(crate::locale::text("Target branch"))
                            .child(div().flex_1().child(Input::new(&self.target))),
                    )
                    .when(remotes.len() > 1, |d| {
                        let names = remotes.clone();
                        d.child(
                            div()
                                .debug_selector(|| "push-dialog-remote".to_owned())
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(crate::locale::text("Remote"))
                                .child(
                                    RadioGroup::horizontal("push-dialog-remote")
                                        .children(
                                            remotes
                                                .iter()
                                                .enumerate()
                                                .map(|(i, r)| Radio::new(("push-dialog-remote", i)).label(r.clone())),
                                        )
                                        .selected_index(picked)
                                        .on_click(cx.listener(move |this, i: &usize, _, cx| {
                                            if let Some(r) = names.get(*i) {
                                                this.set_remote(r.clone(), cx);
                                            }
                                        })),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_4()
                            .child(self.check(
                                "push-dialog-tags",
                                "Push tags:",
                                self.tags,
                                cx,
                                |d, v| d.tags = v,
                                false,
                            ))
                            .child(
                                RadioGroup::horizontal("push-dialog-tag-mode")
                                    .child(Radio::new("push-dialog-tags-all").label(crate::locale::text("All")))
                                    .child(
                                        Radio::new("push-dialog-tags-branch")
                                            .label(crate::locale::text("Current Branch")),
                                    )
                                    .selected_index(Some(if self.all_tags { 0 } else { 1 }))
                                    .disabled(!self.tags)
                                    .on_click(cx.listener(|this, i: &usize, _, cx| this.set_all_tags(*i == 0, cx))),
                            ),
                    )
                    .child(self.check("push-dialog-hooks", "Run Git hooks", self.hooks, cx, |d, v| d.hooks = v, false))
                    .child(self.check(
                        "push-dialog-force",
                        "Force push (with lease)",
                        self.force && !protected,
                        cx,
                        |d, v| d.force = v,
                        protected,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("push-dialog-cancel")
                                    .label(crate::locale::text("Cancel"))
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            )
                            .child(
                                div().debug_selector(|| "push-dialog-run".to_owned()).child(
                                    Button::new("push-dialog-run")
                                        .primary()
                                        .label(crate::locale::text("Push"))
                                        .disabled(busy || self.plan.is_none())
                                        .on_click(cx.listener(|this, _, window, cx| this.run_push(window, cx))),
                                ),
                            ),
                    )
            }
            Mode::Update => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.fg_strong)
                        .child(crate::locale::text("Update Project")),
                )
                .child(self.check(
                    "update-dialog-rebase",
                    "Rebase instead of merge",
                    self.rebase,
                    cx,
                    |d, v| d.rebase = v,
                    false,
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("update-dialog-cancel")
                                .label(crate::locale::text("Cancel"))
                                .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                        )
                        .child(
                            div().debug_selector(|| "update-dialog-fetch".to_owned()).child(
                                Button::new("update-dialog-fetch")
                                    .label(crate::locale::text("Fetch only"))
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.git.update(cx, |g, cx| g.fetch(cx));
                                        this.close(cx);
                                    })),
                            ),
                        )
                        .child(
                            div().debug_selector(|| "update-dialog-run".to_owned()).child(
                                Button::new("update-dialog-run")
                                    .primary()
                                    .label(crate::locale::text("Update"))
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.run_update(cx))),
                            ),
                        ),
                ),
        };
        div()
            .id("sync-scrim")
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(p.scrim)
            .track_focus(&self.focus)
            .occlude()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close(cx);
                }
            }))
            .child(
                div()
                    .debug_selector(|| "sync-dialog".to_owned())
                    .w(px(520.))
                    .p_4()
                    .rounded(metrics::DIALOG_RADIUS)
                    .border_1()
                    .border_color(p.border_popup)
                    .bg(p.dialog)
                    .text_color(p.fg)
                    .shadow_lg()
                    .child(body),
            )
            .into_any_element()
    }
}
