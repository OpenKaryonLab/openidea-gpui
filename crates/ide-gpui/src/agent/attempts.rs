//! Explicit review before sharing conversation text or starting two worktrees.
use super::*;
use ide_agent::AgentConfigChoice;

pub struct Review {
    pub source: Option<String>,
    pub target: Option<String>,
    pub text: Entity<TextareaState>,
    model: Option<AgentConfigChoice>,
    original: String,
    project: std::sync::Weak<ide_host::Project>,
    submitting: bool,
    /// The first attempt, kept when the second could not be prepared; a retry reuses it.
    pub first: Option<String>,
    /// The branch of the handed-off task's worktree: the new task does not start there.
    pub worktree: Option<String>,
}

fn context(entries: &[AgentEntry], provider: Option<&AgentProvider>) -> String {
    let mut review = entries
        .iter()
        .filter_map(|entry| match entry {
            AgentEntry::User { text, .. } => Some(format!("User\n{text}")),
            AgentEntry::Agent { text, .. } => Some(format!("Assistant\n{text}")),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    if let Some(provider) = provider {
        for value in provider.env.values().filter(|v| !v.is_empty()) {
            review = review.replace(value, "[redacted]");
        }
    }
    review
}

impl AgentPanel {
    pub fn review_attempt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(project) = self.backend.host.project(&self.backend.window) else { return };
        let source = self.selected.clone();
        let worktree = self.selected_task().filter(|t| t.isolation == Isolation::Worktree).map(|t| {
            t.branch.clone().unwrap_or_else(|| t.cwd.0.file_name().unwrap_or_default().to_string_lossy().into_owned())
        });
        let (original, from) = match self.selected_task() {
            Some(t) => {
                let provider = self.providers.iter().find(|p| p.id == t.provider);
                let Some(entries) = self.entries.get(&t.id) else { return };
                (context(entries, provider), Some(t.provider.clone()))
            }
            None => {
                if !self.files.is_empty() || !self.images.is_empty() {
                    self.error = Some("Remove attachments before comparing worktrees.".into());
                    cx.notify();
                    return;
                }
                (composer_text(&self.composer, cx), self.provider.clone())
            }
        };
        let target = self.providers.iter().find(|p| p.installed && Some(&p.id) != from.as_ref()).map(|p| p.id.clone());
        let text = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx).auto_grow(6, 18);
            state.set_value(original.clone(), window, cx);
            state
        });
        self.picker = None;
        self.error = None;
        self.review = Some(Review {
            source,
            target,
            text,
            original,
            model: None,
            submitting: false,
            project: Arc::downgrade(&project),
            first: None,
            worktree,
        });
        cx.notify();
    }

    pub fn confirm_attempt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = &self.review else { return };
        if review.submitting || review.source != self.selected {
            return;
        }
        let Some(target) = review.target.clone() else { return };
        let Ok(project) = self.backend.host.project(&self.backend.window) else { return };
        if !review.project.ptr_eq(&Arc::downgrade(&project)) {
            return;
        }
        let text = review.text.read(cx).value().to_string();
        if text.trim().is_empty() {
            self.error = Some("Enter the message to send.".into());
            cx.notify();
            return;
        }
        let source = review.source.clone();
        let model = review.model.clone();
        let first = review.first.clone();
        let request = self.new_task_request(
            AgentPrompt { text: text.clone(), ..Default::default() },
            self.provider.clone().unwrap_or_default(),
            false,
        );
        let input = review.text.clone();
        let compare = source.is_none();
        self.error = None;
        self.review.as_mut().unwrap().submitting = true;
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            // The window can change projects while the trust prompt or worker is pending.
            if !Arc::ptr_eq(&project, &host.project(&w)?) {
                return Err(ide_core::IdeError::invalid("Project changed. Review the message again."));
            }
            project.require_trust()?;
            if let Some(source) = source {
                project.agents.handoff(&source, target, text).await.map(|task| vec![task])
            } else {
                project.agents.compare(request, target, model, first).await
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            this.update_in(cx, |this, window, cx| {
                let Some(review) = this.review.as_mut().filter(|r| r.text == input) else { return };
                review.submitting = false;
                match result {
                    Err(error) => this.error = Some(error.message),
                    // The second attempt could not be prepared: the first waits for the retry.
                    Ok(mut tasks) if compare && tasks.len() == 1 => {
                        let first = tasks.remove(0);
                        this.error = first.error.clone();
                        review.first = Some(first.id.clone());
                        if this.task(&first.id).is_none() {
                            this.tasks.insert(0, first);
                        }
                    }
                    Ok(tasks) => {
                        if compare && review.original == composer_text(&this.composer, cx) {
                            this.composer.update(cx, |c, cx| c.set_value("", window, cx));
                            this.new_task_created();
                        }
                        this.review = None;
                        let selected = tasks.first().map(|t| t.id.clone());
                        for task in tasks {
                            if this.task(&task.id).is_none() {
                                this.tasks.insert(0, task);
                            }
                        }
                        this.select(selected, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn review_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let review = self.review.as_ref()?;
        let compare = review.source.is_none();
        let p = *theme::palette(cx);
        let from = self.selected_task().map(|t| &t.provider).or(self.provider.as_ref());
        let target = self.providers.iter().find(|p| p.installed && Some(&p.id) == review.target.as_ref());
        let models = target.and_then(|t| t.config.iter().find(|o| o.category.as_deref() == Some("model")));
        let description = if compare {
            format!(
                "Compare {} with a second agent. Both start from the same commit of {} in separate worktrees. Review changes before applying. Keep or remove each worktree when deleting its task.",
                from.map_or("the first agent", String::as_str),
                self.base.as_deref().unwrap_or("HEAD")
            )
        } else {
            let mut text = "Review the message for a new task in this project. Only this text is sent. Remove anything private. The destination uses its own permissions.".to_owned();
            if let Some(branch) = &review.worktree {
                text.push_str(&format!(
                    " The new task starts in the project folder, not in this task's worktree ({branch})."
                ));
            }
            text
        };
        Some(
            div()
                .id("agent-review")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .child(div().text_color(p.fg_strong).child(if compare {
                    "Compare attempts"
                } else {
                    "Hand off conversation"
                }))
                .child(description)
                .child(div().flex().flex_row().flex_wrap().gap_1().children(
                    self.providers.iter().filter(|v| v.installed && (compare || Some(&v.id) != from)).map(|v| {
                        let id = v.id.clone();
                        let selector = format!("agent-target-{id}");
                        Button::new(SharedString::from(selector.clone()))
                            .debug_selector(move || selector)
                            .small()
                            .label(v.name.clone())
                            .when(review.target.as_ref() == Some(&id), |b| b.primary())
                            .disabled(review.submitting)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(review) = &mut this.review {
                                    review.target = Some(id.clone());
                                    review.model = None;
                                    cx.notify();
                                }
                            }))
                    }),
                ))
                .when(compare, |d| {
                    d.when_some(models, |d, models| {
                        d.child(div().flex().flex_row().flex_wrap().gap_1().children(
                            models.values.iter().enumerate().map(|(i, m)| {
                                let choice = AgentConfigChoice { id: models.id.clone(), value: m.value.clone() };
                                Button::new(("agent-review-model", i))
                                    .small()
                                    .label(m.name.clone())
                                    .when(review.model.as_ref() == Some(&choice), |b| b.primary())
                                    .disabled(review.submitting)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(review) = &mut this.review {
                                            review.model = Some(choice.clone());
                                            cx.notify();
                                        }
                                    }))
                            }),
                        ))
                    })
                })
                .when(target.is_none(), |d| d.child("Select an installed destination agent."))
                .child(Textarea::new(&review.text).disabled(review.submitting))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(
                            Button::new("agent-review-confirm")
                                .debug_selector(|| "agent-review-confirm".into())
                                .small()
                                .primary()
                                .label(if compare { "Start both attempts" } else { "Send reviewed text" })
                                .disabled(target.is_none() || review.submitting || (compare && from.is_none()))
                                .on_click(cx.listener(|this, _, window, cx| this.confirm_attempt(window, cx))),
                        )
                        .child(
                            Button::new("agent-review-cancel")
                                .debug_selector(|| "agent-review-cancel".into())
                                .small()
                                .label("Cancel")
                                .disabled(review.submitting)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.review = None;
                                    this.error = None;
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn comparison_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let task = self.selected_task()?;
        let group = task.comparison.as_ref()?;
        let commit = task.base_commit.as_deref()?;
        let mut attempts = self.tasks.iter().filter(|t| t.comparison.as_ref() == Some(group)).collect::<Vec<_>>();
        attempts.sort_by_key(|t| t.title.clone());
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .child(div().truncate().child(format!("Starting revision {commit}")))
                .children(attempts.into_iter().map(|t| {
                    let id = t.id.clone();
                    let cost = t
                        .usage
                        .as_ref()
                        .and_then(|u| u.cost.as_ref())
                        .map(|c| format!(" · {:.2} {}", c.amount, c.currency))
                        .unwrap_or_default();
                    let model = t.model.as_ref().map(|m| format!(" · {m}")).unwrap_or_default();
                    let label = format!("{}{model} · {:?}{cost}", t.provider, t.status);
                    Button::new(SharedString::from(format!("agent-attempt-{id}")))
                        .small()
                        .label(label)
                        .when(task.id == id, |b| b.primary())
                        .tooltip("Review this attempt's changes")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.selected.as_ref() != Some(&id) {
                                this.select(Some(id.clone()), cx);
                            }
                            if this.changes.is_none() {
                                this.toggle_changes(window, cx);
                            }
                        }))
                }))
                .into_any_element(),
        )
    }
}
