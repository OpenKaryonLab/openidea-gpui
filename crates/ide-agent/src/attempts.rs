//! Independent attempts and provider handoff. Neither path copies a live session.
use super::*;

impl AgentManager {
    fn require_installed(&self, id: &str) -> IdeResult<()> {
        if !self.shared.spec(id).is_some_and(|spec| provider::describe(&spec).installed) {
            return Err(IdeError::unavailable("The selected agent is unavailable. Check Agent Settings."));
        }
        Ok(())
    }

    /// A handoff starts a new conversation with only the approved prose. No session,
    /// settings, permissions, tools, pending questions or attachments are inherited.
    pub async fn handoff(&self, source: &str, provider: String, mut text: String) -> IdeResult<AgentTask> {
        let original = self.task(source)?.state.lock().task.provider.clone();
        if original == provider {
            return Err(IdeError::invalid("Choose a different agent for the handoff."));
        }
        self.require_installed(&provider)?;
        if let Some(spec) = self.shared.spec(&original) {
            for (_, value) in spec.env {
                if !value.is_empty() {
                    text = text.replace(&value, "[redacted]");
                }
            }
        }
        let mut config = self.shared.known_config(&provider);
        config::ask_for_approvals(&mut config);
        let choices = config
            .into_iter()
            .filter(|c| matches!(c.category.as_deref(), Some("mode" | "approval" | "permissions")))
            .filter_map(|o| Some(AgentConfigChoice { id: o.id, value: o.current? }))
            .collect();
        self.create(NewAgentTask {
            provider,
            prompt: AgentPrompt { text, ..Default::default() },
            config: choices,
            ..Default::default()
        })
        .await
    }

    /// Prepare both isolated checkouts *before* dispatching the shared prompt. The
    /// second resolves the first's commit object, even if the branch moved meanwhile.
    /// Both get the request's MCP, skill and memory settings; the second also gets the
    /// request's choices (permission mode…) that its agent offers, then `model`.
    /// When the second cannot be prepared, the first alone comes back failed and unprompted:
    /// passing its id as `first` again reuses its worktree instead of preparing another.
    pub async fn compare(
        &self,
        request: NewAgentTask,
        other: String,
        model: Option<AgentConfigChoice>,
        first: Option<String>,
    ) -> IdeResult<Vec<AgentTask>> {
        self.require_installed(&request.provider)?;
        self.require_installed(&other)?;
        if !request.prompt.files.is_empty() || !request.prompt.images.is_empty() {
            return Err(IdeError::invalid("Compare a text prompt without attachments."));
        }
        let known = self.shared.known_config(&other);
        let offered = |c: &AgentConfigChoice| {
            other == request.provider
                || known.iter().any(|o| {
                    o.id == c.id
                        && o.category.as_deref() != Some("model")
                        && o.values.iter().any(|v| v.value == c.value)
                })
        };
        let mut second_config: Vec<AgentConfigChoice> = request.config.iter().filter(|c| offered(c)).cloned().collect();
        if let Some(model) = model {
            second_config.retain(|c| c.id != model.id);
            second_config.push(model);
        }
        let prompt = request.prompt;
        let title = title_of(&prompt);
        let prepare = |provider, base, config| NewAgentTask {
            provider,
            config,
            prompt: prompt.clone(),
            isolation: Isolation::Worktree,
            base,
            idle: true,
            mcp_overrides: request.mcp_overrides.clone(),
            skill_overrides: request.skill_overrides.clone(),
            memory_overrides: request.memory_overrides.clone(),
            ..Default::default()
        };
        let first = match first {
            Some(id) => self.unprompted_attempt(&id, &request.provider)?,
            None => {
                self.create_with_meta(
                    prepare(request.provider.clone(), request.base, request.config),
                    Some(format!("A · {} · {title}", request.provider)),
                    None,
                    Some(uuid::Uuid::new_v4().simple().to_string()),
                )
                .await?
            }
        };
        let second = self
            .create_with_meta(
                prepare(other.clone(), first.base_commit.clone(), second_config),
                Some(format!("B · {other} · {title}")),
                None,
                first.comparison.clone(),
            )
            .await;
        let second = match second {
            Ok(task) => task,
            Err(error) => {
                // Even a setup failure never silently removes a checkout; a retry reuses it.
                let task = self.task(&first.id)?;
                task.set_status(AgentStatus::Failed, Some(format!("Could not prepare {other}: {}", error.message)));
                return Ok(vec![task.state.lock().snapshot()]);
            }
        };
        let mut attempts = Vec::new();
        for id in [first.id, second.id] {
            let task = self.task(&id)?;
            if let Err(error) = self.prompt(&id, prompt.clone(), false).await {
                task.set_status(AgentStatus::Failed, Some(error.message));
            }
            attempts.push(task.state.lock().snapshot());
        }
        Ok(attempts)
    }

    /// The first attempt of a comparison whose second could not be prepared, still as it was created.
    fn unprompted_attempt(&self, id: &str, provider: &str) -> IdeResult<AgentTask> {
        let task = self.task(id)?;
        let group = task.state.lock().task.comparison.clone();
        let alone = group.is_some()
            && !self.tasks.read().values().any(|t| t.id != id && t.state.lock().task.comparison == group);
        let s = task.state.lock();
        if !alone
            || s.task.provider != provider
            || s.task.status != AgentStatus::Failed
            || s.busy
            || s.removing_worktree
            || !s.history.turns.is_empty()
            || !s.task.cwd.0.is_dir()
        {
            return Err(IdeError::invalid("The first attempt changed. Start the comparison again."));
        }
        Ok(s.snapshot())
    }
}
