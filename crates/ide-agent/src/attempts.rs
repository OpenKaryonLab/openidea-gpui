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
    pub async fn compare(
        &self,
        request: NewAgentTask,
        other: String,
        model: Option<AgentConfigChoice>,
    ) -> IdeResult<Vec<AgentTask>> {
        self.require_installed(&request.provider)?;
        self.require_installed(&other)?;
        if !request.prompt.files.is_empty() || !request.prompt.images.is_empty() {
            return Err(IdeError::invalid("Compare a text prompt without attachments."));
        }
        let prompt = request.prompt;
        let title = title_of(&prompt);
        let group = uuid::Uuid::new_v4().simple().to_string();
        let prepare = |provider, base, config| NewAgentTask {
            provider,
            config,
            prompt: prompt.clone(),
            isolation: Isolation::Worktree,
            base,
            idle: true,
            ..Default::default()
        };
        let first = self
            .create_with_meta(
                prepare(request.provider.clone(), request.base, request.config),
                Some(format!("A · {} · {title}", request.provider)),
                None,
                Some(group.clone()),
            )
            .await?;
        let second = self
            .create_with_meta(
                prepare(other.clone(), first.base_commit.clone(), model.into_iter().collect()),
                Some(format!("B · {other} · {title}")),
                None,
                Some(group),
            )
            .await;
        let second = match second {
            Ok(task) => task,
            Err(error) => {
                // Even a setup failure never silently removes a checkout.
                self.task(&first.id)?
                    .set_status(AgentStatus::Failed, Some(format!("Could not prepare {other}: {}", error.message)));
                return Err(error);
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
}
