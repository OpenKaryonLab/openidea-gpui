//! Models the agent doesn't list (`ConfigPickers.tsx`): the search box of the model picker also takes a model ID, for
//! agents that accept any. Typed IDs are kept per agent in `agents.customModels`.

use super::{AgentPanel, Picker};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use ide_agent::{AgentConfigOption, AgentConfigValue, AgentConfigVia};

pub(super) struct ModelSearch {
    pub input: Entity<InputState>,
    _subscription: Subscription,
}

fn is_model(option: &AgentConfigOption) -> bool {
    option.category.as_deref() == Some("model")
}

fn entry(id: &str) -> AgentConfigValue {
    AgentConfigValue {
        value: id.to_owned(),
        name: id.to_owned(),
        description: None,
        cost_category: None,
        usage_multiplier: None,
        pricing: None,
    }
}

/// Adds the typed `models` to the agent's model option, which an agent that reported none gets too.
pub fn with_typed(config: &mut Vec<AgentConfigOption>, models: &[String]) {
    if !config.iter().any(is_model) {
        config.push(AgentConfigOption {
            id: "model".into(),
            name: "Model".into(),
            description: None,
            category: Some("model".into()),
            current: None,
            default_value: None,
            values: Vec::new(),
            via: AgentConfigVia::Option,
            boolean: None,
        });
    }
    for option in config.iter_mut().filter(|o| is_model(o)) {
        for id in models {
            if !option.values.iter().any(|v| v.value == *id) {
                option.values.push(entry(id));
            }
        }
    }
}

/// The models `query` finds by name or ID, and the ID it offers to use as typed.
pub fn matches<'a>(values: &'a [AgentConfigValue], query: &str) -> (Vec<&'a AgentConfigValue>, Option<String>) {
    let query = query.trim();
    let wanted = query.to_lowercase();
    let found =
        values.iter().filter(|v| [&v.name, &v.value].iter().any(|s| s.to_lowercase().contains(&wanted))).collect();
    let typed = (!query.is_empty() && !values.iter().any(|v| v.value == query)).then(|| query.to_owned());
    (found, typed)
}

impl AgentPanel {
    /// The typed models of the agent shown, when it takes IDs it doesn't list.
    pub(super) fn typed_models(&self) -> Option<&[String]> {
        let id = self.selected_task().map(|t| &t.provider).or(self.provider.as_ref())?;
        let provider = self.providers.iter().find(|p| p.id == *id).filter(|p| p.accepts_any_model)?;
        Some(self.display.custom_models.get(&provider.id).map_or(&[], Vec::as_slice))
    }

    /// The shown picker lists models and takes a typed one.
    pub(super) fn takes_typed_model(&self) -> bool {
        matches!(self.picker, Some(Picker::Config(n)) if self.config_options().get(n).is_some_and(is_model))
            && self.typed_models().is_some()
    }

    /// Opens (or closes) the picker of setting `index`, with the caret in its search box when it has one.
    pub(super) fn open_config_picker(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_picker(Picker::Config(index), cx);
        self.model_search = None;
        if self.takes_typed_model() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder(crate::locale::text("Search or enter a model ID")));
            let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.enter_model(window, cx),
                _ => {}
            });
            input.update(cx, |i, cx| i.focus(window, cx));
            self.model_search = Some(ModelSearch { input, _subscription: subscription });
        }
    }

    pub(super) fn model_query(&self, cx: &App) -> String {
        self.model_search.as_ref().map(|s| s.input.read(cx).value().to_string()).unwrap_or_default()
    }

    /// Enter takes the first listed match, else the ID as typed.
    fn enter_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(option) = self.config_options().into_iter().find(is_model) else { return };
        let (found, typed) = matches(&option.values, &self.model_query(cx));
        let Some(value) = found.first().map(|v| v.value.clone()).or(typed) else { return };
        self.choose_model(&option.id, value, window, cx);
    }

    /// Escape in the search box closes the picker.
    pub(super) fn close_model_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model_search = None;
        self.picker = None;
        self.composer.update(cx, |c, cx| c.focus(window, cx));
        cx.notify();
    }

    /// Uses model `value`, keeping one the agent doesn't list for the next time.
    pub(super) fn choose_model(&mut self, option: &str, value: String, window: &mut Window, cx: &mut Context<Self>) {
        let listed = self.config_options().iter().any(|o| o.id == option && o.values.iter().any(|v| v.value == value));
        if !listed && let Some(mut models) = self.typed_models().map(<[String]>::to_vec) {
            models.push(value.clone());
            self.set_typed_models(models, cx);
        }
        self.close_model_search(window, cx);
        self.choose_config(option, value, cx);
    }

    pub(super) fn forget_model(&mut self, model: &str, cx: &mut Context<Self>) {
        let Some(models) = self.typed_models() else { return };
        self.set_typed_models(models.iter().filter(|m| *m != model).cloned().collect(), cx);
    }

    fn set_typed_models(&mut self, models: Vec<String>, cx: &mut Context<Self>) {
        let Some(id) = self.selected_task().map(|t| t.provider.clone()).or_else(|| self.provider.clone()) else {
            return;
        };
        if models.is_empty() {
            self.display.custom_models.remove(&id);
        } else {
            self.display.custom_models.insert(id, models);
        }
        self.set_display("customModels", serde_json::json!(self.display.custom_models), cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_query_finds_models_by_name_or_id_and_offers_an_unlisted_id() {
        let mut config = Vec::new();
        with_typed(&mut config, &["relay/glm-6".into()]);
        with_typed(&mut config, &["relay/glm-6".into(), "opus-next".into()]);
        let values = &config[0].values;
        assert_eq!(values.len(), 2);
        let names = |query: &str| {
            let (found, typed) = matches(values, query);
            (found.iter().map(|v| v.value.clone()).collect::<Vec<_>>(), typed)
        };
        assert_eq!(names(" "), (vec!["relay/glm-6".into(), "opus-next".into()], None));
        assert_eq!(names("GLM"), (vec!["relay/glm-6".into()], Some("GLM".into())));
        assert_eq!(names("opus-next"), (vec!["opus-next".into()], None));
        assert_eq!(names("other"), (vec![], Some("other".into())));
    }
}
