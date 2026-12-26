//! Model providers (`ModelServicesPage.tsx`, `ModelService.tsx`): the Providers page of Agent Settings keeps addresses
//! that serve models, each with its API key, protocol and models. An agent's Configure page picks one of their models,
//! and the agent's new sessions run on it. The keys stay in the host's credential store: a saved one is never read back.

use super::AgentPanel;
use super::agents::{field, form_page};
use crate::locale;
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::AgentProvider;
use ide_ai::{AiCatalog, AiModel, AiProtocol, AiSelection, AiService};
use ide_host::ops;
use std::collections::BTreeMap;

/// The Providers page.
pub struct ProvidersPage {
    /// The saved providers without their keys; `None` while they are read.
    pub catalog: Option<Result<AiCatalog, String>>,
    pub form: Option<ProviderForm>,
    /// The last change's result, and whether it failed.
    pub notice: Option<(String, bool)>,
}

/// A provider while it is added or edited; Apply saves it.
pub struct ProviderForm {
    /// What the fields don't show, as it was when the form opened.
    service: AiService,
    new: bool,
    pub name: Entity<InputState>,
    pub url: Entity<InputState>,
    pub key: Entity<InputState>,
    pub protocol: AiProtocol,
    pub models: Entity<TextareaState>,
    /// The models Test Connection found.
    pub found: Vec<String>,
    /// A test or a save runs.
    pub busy: bool,
    pub status: Option<String>,
    pub error: Option<String>,
}

/// The providers to start from: brand, protocol, address and the path of its OpenAI routes.
pub const PRESETS: [(&str, &str, AiProtocol, &str, &str); 10] = [
    ("openai", "OpenAI", AiProtocol::Responses, "https://api.openai.com/v1", ""),
    ("anthropic", "Anthropic", AiProtocol::Anthropic, "https://api.anthropic.com", ""),
    ("gemini", "Google Gemini", AiProtocol::Gemini, "https://generativelanguage.googleapis.com", ""),
    ("deepseek", "DeepSeek", AiProtocol::ChatCompletions, "https://api.deepseek.com/v1", ""),
    ("openRouter", "OpenRouter", AiProtocol::ChatCompletions, "https://openrouter.ai/api/v1", ""),
    ("newApi", "New API", AiProtocol::ChatCompletions, "", "/v1"),
    ("ollama", "Ollama", AiProtocol::ChatCompletions, "http://localhost:11434/v1", ""),
    ("lmStudio", "LM Studio", AiProtocol::ChatCompletions, "http://localhost:1234/v1", ""),
    ("vllm", "vLLM", AiProtocol::ChatCompletions, "http://localhost:8000/v1", ""),
    ("custom", "Custom", AiProtocol::ChatCompletions, "", ""),
];

const PROTOCOLS: [(AiProtocol, &str); 5] = [
    (AiProtocol::Responses, "OpenAI Responses"),
    (AiProtocol::ChatCompletions, "OpenAI Chat Completions"),
    (AiProtocol::Anthropic, "Anthropic Messages"),
    (AiProtocol::AnthropicBearer, "Anthropic Messages (Bearer token)"),
    (AiProtocol::Gemini, "Gemini"),
];

/// Tallest the list of models found is drawn.
const FOUND_HEIGHT: f32 = 160.;

/// The names Claude Code picks models by.
const ALIASES: [(&str, &str); 3] = [("opus", "Opus"), ("sonnet", "Sonnet"), ("haiku", "Haiku")];

fn protocol_label(protocol: AiProtocol) -> &'static str {
    PROTOCOLS.iter().find(|(p, _)| *p == protocol).map_or("", |(_, label)| label)
}

/// The protocols a built-in agent (or a copy of it) takes a provider's models over; none when it takes no provider.
pub fn agent_protocols(agent: &AgentProvider) -> &'static [AiProtocol] {
    use AiProtocol::*;
    match agent.base.as_deref().unwrap_or(&agent.id) {
        "claude" => &[Anthropic, AnthropicBearer],
        "codex" => &[Responses],
        "gemini" => &[Gemini],
        "qwen" => &[ChatCompletions],
        "opencode" => &[ChatCompletions, Responses, Anthropic],
        _ => &[],
    }
}

/// `name`, or its first numbered form no provider has.
pub fn free_name(services: &[AiService], name: &str) -> String {
    let taken = |name: &str| services.iter().any(|s| s.name.trim().eq_ignore_ascii_case(name));
    if !taken(name) {
        return name.to_owned();
    }
    (2..).map(|n| format!("{name} {n}")).find(|name| !taken(name)).unwrap_or_default()
}

/// The models `text` lists, one a line. One the saved `service` has stays as it is, unless its protocol was the
/// service's and that one changed to `protocol`.
pub fn models_of(text: &str, protocol: AiProtocol, service: &AiService) -> Vec<AiModel> {
    let mut out: Vec<AiModel> = Vec::new();
    for id in text.lines().map(str::trim).filter(|id| !id.is_empty()) {
        if !out.iter().any(|m| m.id == id) {
            let new = AiModel { id: id.to_owned(), protocol, enabled: true };
            let saved = service.models.iter().filter(|m| m.id == id).cloned();
            let mut found: Vec<AiModel> = saved.collect();
            if found.is_empty() {
                found.push(new);
            }
            for mut model in found {
                if model.protocol == service.protocol {
                    model.protocol = protocol;
                }
                if !out.contains(&model) {
                    out.push(model);
                }
            }
        }
    }
    out
}

/// The models `agent` can run on, as (label, choice), by provider.
pub fn choices(catalog: &AiCatalog, agent: &AgentProvider) -> Vec<(String, AiSelection)> {
    let protocols = agent_protocols(agent);
    catalog
        .services
        .iter()
        .flat_map(|s| s.models.iter().map(move |m| (s, m)))
        .filter(|(_, m)| m.enabled && protocols.contains(&m.protocol))
        .map(|(s, m)| {
            let selection = AiSelection {
                service_id: s.id.clone(),
                model: m.id.clone(),
                protocol: m.protocol,
                overrides: BTreeMap::new(),
            };
            (format!("{} \u{b7} {}", s.name, m.id), selection)
        })
        .collect()
}

/// The label of the model `selection` names, while its provider is there.
fn selection_label(catalog: &AiCatalog, selection: &AiSelection) -> Option<String> {
    let service = catalog.services.iter().find(|s| s.id == selection.service_id)?;
    Some(format!("{} \u{b7} {}", service.name, selection.model))
}

/// A form's service, with the changes its fields hold.
fn edited(form: &ProviderForm, cx: &App) -> AiService {
    let mut service = form.service.clone();
    service.name = form.name.read(cx).value().trim().to_owned();
    service.base_url = form.url.read(cx).value().trim().to_owned();
    let key = form.key.read(cx).value().trim().to_owned();
    service.api_key = (!key.is_empty()).then_some(key);
    service.models = models_of(&form.models.read(cx).value(), form.protocol, &form.service);
    service.protocol = form.protocol;
    service
}

impl AgentPanel {
    pub(super) fn open_providers_page(&mut self, cx: &mut Context<Self>) {
        if self.model_providers.is_none() {
            self.model_providers = Some(ProvidersPage { catalog: None, form: None, notice: None });
        }
        self.load_model_providers(cx);
    }

    /// Reads the saved providers, for the page and for the agents' Configure.
    pub(super) fn load_model_providers(&mut self, cx: &mut Context<Self>) {
        let page = self.model_providers.get_or_insert(ProvidersPage { catalog: None, form: None, notice: None });
        page.notice = None;
        let call = self.backend.call(cx, |host, w| async move { ops::agent::agent_model_services(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let result = call.await.map_err(|e| e.message);
            this.update(cx, |this, cx| {
                if let Some(page) = this.model_providers.as_mut() {
                    page.catalog = Some(result);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn provider_catalog(&self) -> Option<&AiCatalog> {
        self.model_providers.as_ref()?.catalog.as_ref()?.as_ref().ok()
    }

    /// Saves `catalog`; `done` is what the page then says.
    fn save_providers(&mut self, catalog: AiCatalog, done: String, cx: &mut Context<Self>) {
        let call = self
            .backend
            .call(cx, move |host, w| async move { ops::agent::agent_set_model_services(&host, &w, catalog).await });
        if let Some(form) = self.model_providers.as_mut().and_then(|p| p.form.as_mut()) {
            (form.busy, form.error) = (true, None);
        }
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let Some(page) = this.model_providers.as_mut() else { return };
                match (result, page.form.as_mut()) {
                    (Ok(catalog), _) => {
                        page.catalog = Some(Ok(catalog));
                        page.form = None;
                        page.notice = Some((done, false));
                    }
                    (Err(e), Some(form)) => (form.busy, form.error) = (false, Some(e.message)),
                    (Err(e), None) => page.notice = Some((e.message, true)),
                }
                this.load_providers(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Opens the form of a new provider that starts as preset `id`.
    pub fn provider_add(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((preset, brand, protocol, url, path)) = PRESETS.iter().find(|p| p.0 == id) else { return };
        let Some(catalog) = self.provider_catalog() else { return };
        let service = AiService {
            id: uuid::Uuid::new_v4().to_string(),
            name: free_name(&catalog.services, brand),
            preset: (*preset).into(),
            base_url: (*url).into(),
            protocol: *protocol,
            models: Vec::new(),
            openai_path: (*path).into(),
            anthropic_path: String::new(),
            gemini_path: String::new(),
            timeout_seconds: 12,
            api_key: None,
            has_key: false,
        };
        self.provider_form(service, true, window, cx);
    }

    /// Opens the form of provider `id`; of a copy of it without its key when `copy`.
    pub fn provider_edit(&mut self, id: &str, copy: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(catalog) = self.provider_catalog() else { return };
        let Some(mut service) = catalog.services.iter().find(|s| s.id == id).cloned() else { return };
        if copy {
            service.id = uuid::Uuid::new_v4().to_string();
            service.name = free_name(&catalog.services, &service.name);
            service.has_key = false;
        }
        self.provider_form(service, copy, window, cx);
    }

    fn provider_form(&mut self, service: AiService, new: bool, window: &mut Window, cx: &mut Context<Self>) {
        let input = |value: &str, placeholder: SharedString, window: &mut Window, cx: &mut Context<Self>| {
            let value = value.to_owned();
            cx.new(|cx| {
                let mut state = InputState::new(window, cx).placeholder(placeholder);
                state.set_value(value, window, cx);
                state
            })
        };
        let hint = if service.has_key { "Saved key \u{b7} enter to replace" } else { "Optional for local providers" };
        let models: Vec<&str> = service.models.iter().map(|m| m.id.as_str()).collect();
        let models = models.join("\n");
        let form = ProviderForm {
            name: input(&service.name, locale::text("Name"), window, cx),
            url: input(&service.base_url, "https://".into(), window, cx),
            key: cx.new(|cx| InputState::new(window, cx).masked(true).placeholder(locale::text(hint))),
            protocol: service.protocol,
            models: cx.new(|cx| {
                let mut state = TextareaState::new(window, cx).auto_grow(3, 10).placeholder(locale::text("Model ID"));
                state.set_value(models, window, cx);
                state
            }),
            found: Vec::new(),
            busy: false,
            status: None,
            error: None,
            service,
            new,
        };
        let first = if form.service.base_url.is_empty() { &form.url } else { &form.key };
        first.update(cx, |s, cx| s.focus(window, cx));
        if let Some(page) = self.model_providers.as_mut() {
            page.form = Some(form);
            page.notice = None;
        }
        cx.notify();
    }

    /// Saves the form. Agents that ran on a model it no longer has go back to their own settings.
    pub fn provider_apply(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.model_providers.as_ref().and_then(|p| p.form.as_ref()) else { return };
        let Some(catalog) = self.provider_catalog() else { return };
        let service = edited(form, cx);
        let mut next = AiCatalog {
            revision: catalog.revision.clone(),
            services: catalog.services.clone(),
            bindings: catalog.bindings.clone(),
        };
        match next.services.iter_mut().find(|s| s.id == service.id) {
            Some(saved) => *saved = service.clone(),
            None => next.services.push(service.clone()),
        }
        let has = |id: &str, protocol| service.models.iter().any(|m| m.enabled && m.id == id && m.protocol == protocol);
        next.bindings.retain(|_, b| b.service_id != service.id || has(&b.model, b.protocol));
        for binding in next.bindings.values_mut().filter(|b| b.service_id == service.id) {
            let protocol = binding.protocol;
            binding.overrides.retain(|_, id| has(id, protocol));
        }
        let done = locale::message("Saved {name}.", "name", &service.name);
        self.save_providers(next, done, cx);
    }

    /// Asks the address of the form for its models, without sending a prompt.
    pub fn provider_test(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.model_providers.as_mut().and_then(|p| p.form.as_mut()) else { return };
        if form.busy {
            return;
        }
        (form.busy, form.error, form.status) = (true, None, Some(locale::text("Testing\u{2026}").to_string()));
        let service = edited(form, cx);
        let id = service.id.clone();
        let call = self
            .backend
            .call(cx, move |host, w| async move { ops::agent::agent_test_model_service(&host, &w, service).await });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let form = this.model_providers.as_mut().and_then(|p| p.form.as_mut());
                let Some(form) = form.filter(|f| f.service.id == id) else { return };
                (form.busy, form.status) = (false, None);
                match result {
                    Ok(found) => {
                        let count = found.len().to_string();
                        form.status = Some(locale::message("Connected. Models found: {count}", "count", &count));
                        form.found = found;
                    }
                    Err(e) => {
                        let text =
                            "Could not list models: {error}. Check the address and the key, or type the model IDs.";
                        form.error = Some(locale::message(text, "error", &e.message));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Adds a model Test Connection found to the form's list.
    pub fn provider_add_model(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.model_providers.as_ref().and_then(|p| p.form.as_ref()) else { return };
        form.models.clone().update(cx, |state, cx| {
            let text = state.value().trim_end().to_owned();
            let text = if text.is_empty() { id.to_owned() } else { format!("{text}\n{id}") };
            state.set_value(text, window, cx);
        });
        cx.notify();
    }

    /// The names of the agents that run on provider `id`.
    fn provider_users(&self, catalog: &AiCatalog, id: &str) -> Vec<String> {
        let agents = catalog.bindings.iter().filter(|(_, b)| b.service_id == id).filter_map(|(consumer, _)| {
            let agent = consumer.strip_prefix("agent/")?;
            Some(self.providers.iter().find(|p| p.id == agent).map_or(agent, |p| &p.name).to_owned())
        });
        agents.collect()
    }

    /// Asks, then removes provider `id`; the agents that ran on it go back to their own settings.
    pub fn provider_remove(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(catalog) = self.provider_catalog() else { return };
        let Some(service) = catalog.services.iter().find(|s| s.id == id) else { return };
        let name = service.name.clone();
        let users = self.provider_users(catalog, id);
        let next = || AiCatalog {
            revision: catalog.revision.clone(),
            services: catalog.services.iter().filter(|s| s.id != id).cloned().collect(),
            bindings: catalog
                .bindings
                .iter()
                .filter(|(_, b)| b.service_id != id)
                .map(|(k, b)| (k.clone(), b.clone()))
                .collect(),
        };
        let next = std::cell::Cell::new(Some(next()));
        let body = if users.is_empty() {
            locale::message("Remove \u{201c}{name}\u{201d} and its API key?", "name", &name)
        } else {
            locale::messages(
                "Remove \u{201c}{name}\u{201d} and its API key? These agents go back to their own settings: {agents}",
                &[("name", &name), ("agents", &users.join(", "))],
            )
        };
        let (panel, done) = (cx.entity(), locale::message("Removed {name}.", "name", &name));
        let run = move |_: Option<String>, _: &mut Window, cx: &mut App| {
            if let Some(next) = next.take() {
                panel.update(cx, |this, cx| this.save_providers(next, done.clone(), cx));
            }
        };
        let prompt = Prompt {
            title: locale::message("Remove {name}", "name", &name),
            body,
            input: None,
            choices: vec![Choice::new("Remove", run).danger().primary(), Choice::cancel()],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub(super) fn providers_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let page = self.model_providers.as_ref()?;
        let p = *theme::palette(cx);
        let catalog = match page.catalog.as_ref()? {
            Ok(catalog) => catalog,
            Err(e) => {
                let text = locale::message("Cannot read the providers: {error}", "error", e);
                return Some(div().flex_1().p_3().text_color(p.danger).child(text).into_any_element());
            }
        };
        if let Some(form) = &page.form {
            return Some(self.provider_form_view(form, cx));
        }
        let panel = cx.entity();
        let add = Button::new("agent-providers-add")
            .debug_selector(|| "agent-providers-add".into())
            .small()
            .primary()
            .dropdown_caret(true)
            .label(locale::text("Add Provider"))
            .dropdown_menu(move |menu: PopupMenu, _, _| {
                PRESETS.iter().fold(menu.scrollable(true), |menu, (id, brand, ..)| {
                    let panel = panel.clone();
                    menu.item(PopupMenuItem::new(locale::text(brand)).on_click(move |_, window, cx| {
                        panel.update(cx, |this, cx| this.provider_add(id, window, cx));
                    }))
                })
            });
        let notice = page.notice.as_ref().map(|(text, failed)| {
            div()
                .debug_selector(|| "agent-providers-notice".into())
                .text_size(metrics::fs_small())
                .text_color(if *failed { p.danger } else { p.fg_secondary })
                .child(text.clone())
        });
        let hint = if catalog.services.is_empty() {
            "Add a provider once, then choose its model in the Configure page of each agent."
        } else {
            "Choose a provider's model in the Configure page of an agent. Changes apply to new sessions."
        };
        let cards: Vec<AnyElement> = catalog.services.iter().map(|s| self.provider_card(catalog, s, cx)).collect();
        Some(
            div()
                .id("agent-providers-page")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .child(div().flex().flex_row().child(add))
                .children(notice)
                .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(locale::text(hint)))
                .children(cards)
                .into_any_element(),
        )
    }

    fn provider_card(&self, catalog: &AiCatalog, service: &AiService, cx: &mut Context<Self>) -> AnyElement {
        let button = |kind: &str, label: &'static str| {
            let selector = format!("agent-providers-{kind}-{}", service.name);
            Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .small()
                .ghost()
                .label(locale::text(label))
        };
        let [edit, copy, remove] = [(); 3].map(|_| service.id.clone());
        let actions = vec![
            button("edit", "Edit\u{2026}")
                .on_click(cx.listener(move |this, _, window, cx| this.provider_edit(&edit, false, window, cx)))
                .into_any_element(),
            button("duplicate", "Duplicate\u{2026}")
                .tooltip(locale::text("Add a copy without the API key"))
                .on_click(cx.listener(move |this, _, window, cx| this.provider_edit(&copy, true, window, cx)))
                .into_any_element(),
            button("remove", "Remove")
                .on_click(cx.listener(move |this, _, window, cx| this.provider_remove(&remove, window, cx)))
                .into_any_element(),
        ];
        let count = service.models.iter().filter(|m| m.enabled).count().to_string();
        let mut status = locale::message("Models: {count}", "count", &count);
        let users = self.provider_users(catalog, &service.id);
        if !users.is_empty() {
            let used = locale::message("Used by: {agents}", "agents", &users.join(", "));
            status = format!("{status} \u{b7} {used}");
        }
        self.mcp_card(
            format!("agent-providers-provider-{}", service.name),
            service.name.clone(),
            vec![protocol_label(service.protocol).to_owned()],
            service.base_url.clone(),
            status,
            None,
            actions,
            cx,
        )
    }

    fn provider_form_view(&self, form: &ProviderForm, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let (panel, current) = (cx.entity(), form.protocol);
        let protocol = Button::new("agent-providers-protocol")
            .debug_selector(|| "agent-providers-protocol".into())
            .small()
            .outline()
            .dropdown_caret(true)
            .label(protocol_label(form.protocol))
            .dropdown_menu(move |menu: PopupMenu, _, _| {
                PROTOCOLS.iter().fold(menu, |menu, (protocol, label)| {
                    let panel = panel.clone();
                    menu.item(PopupMenuItem::new(*label).checked(*protocol == current).on_click(move |_, _, cx| {
                        panel.update(cx, |this, cx| {
                            if let Some(form) = this.model_providers.as_mut().and_then(|p| p.form.as_mut()) {
                                form.protocol = *protocol;
                                form.found.clear();
                            }
                            cx.notify();
                        });
                    }))
                })
            });
        let listed = models_of(&form.models.read(cx).value(), form.protocol, &form.service);
        let found: Vec<AnyElement> = form
            .found
            .iter()
            .filter(|id| !listed.iter().any(|m| m.id == **id))
            .map(|id| {
                let (selector, add) = (format!("agent-providers-found-{id}"), id.clone());
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .small()
                    .outline()
                    .label(SharedString::from(format!("+ {id}")))
                    .on_click(cx.listener(move |this, _, window, cx| this.provider_add_model(&add, window, cx)))
                    .into_any_element()
            })
            .collect();
        let models = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(Textarea::new(&form.models))
            .when(!found.is_empty(), |d| {
                d.child(
                    div()
                        .id("agent-providers-found")
                        .max_h(px(FOUND_HEIGHT))
                        .overflow_y_scroll()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_1()
                        .children(found),
                )
            })
            .into_any_element();
        let mut fields = vec![
            field("Name:", "agent-providers-name", Input::new(&form.name).small().into_any_element(), None, cx),
            field(
                "Base URL:",
                "agent-providers-url",
                Input::new(&form.url).small().into_any_element(),
                Some("HTTPS, or HTTP on this computer and the local network."),
                cx,
            ),
            field(
                "API key:",
                "agent-providers-key",
                Input::new(&form.key).small().into_any_element(),
                Some("Kept in the credential store. A changed address needs the key again."),
                cx,
            ),
            field("Protocol:", "agent-providers-protocol-field", protocol.into_any_element(), None, cx),
            field(
                "Models:",
                "agent-providers-models",
                models,
                Some("One model ID a line. Test Connection lists the provider's models without sending a prompt."),
                cx,
            ),
        ];
        if let Some(status) = &form.status {
            fields.push(
                div()
                    .debug_selector(|| "agent-providers-status".into())
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_secondary)
                    .child(status.clone())
                    .into_any_element(),
            );
        }
        let buttons = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1()
            .child(
                Button::new("agent-providers-apply")
                    .debug_selector(|| "agent-providers-apply".into())
                    .small()
                    .primary()
                    .label(locale::text(if form.new { "Add" } else { "Apply" }))
                    .disabled(form.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.provider_apply(cx))),
            )
            .child(
                Button::new("agent-providers-test")
                    .debug_selector(|| "agent-providers-test".into())
                    .small()
                    .ghost()
                    .label(locale::text("Test Connection"))
                    .disabled(form.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.provider_test(cx))),
            )
            .child(
                Button::new("agent-providers-cancel")
                    .debug_selector(|| "agent-providers-cancel".into())
                    .small()
                    .ghost()
                    .label(locale::text("Cancel"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(page) = this.model_providers.as_mut() {
                            page.form = None;
                        }
                        cx.notify();
                    })),
            );
        let title = if form.new { locale::text("Add Provider").to_string() } else { form.service.name.clone() };
        form_page(title, fields, form.error.clone(), "agent-providers-error", buttons, cx)
    }

    /// The Provider field of an agent's Configure page: the model its new sessions run on, and for Claude Code the
    /// models its aliases mean. `None` for an agent that takes no provider.
    pub(super) fn agent_provider_field(
        &self,
        agent: &AgentProvider,
        chosen: Option<&AiSelection>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if agent_protocols(agent).is_empty() {
            return None;
        }
        let catalog = self.provider_catalog()?;
        let choices = choices(catalog, agent);
        let hint = if choices.is_empty() {
            "No provider in the Providers tab has a model this agent can run on."
        } else {
            "Runs new sessions on a provider's model, over the launch settings below."
        };
        let own = locale::text("Use agent settings");
        let label = chosen.and_then(|c| selection_label(catalog, c)).map_or(own.clone(), SharedString::from);
        let (panel, current) = (cx.entity(), chosen.map(|c| (c.service_id.clone(), c.model.clone())));
        let models = choices.clone();
        let pick = Button::new("agent-agents-details-provider")
            .debug_selector(|| "agent-agents-details-provider".into())
            .small()
            .outline()
            .dropdown_caret(true)
            .label(label)
            .dropdown_menu(move |menu: PopupMenu, _, _| {
                let choices = std::iter::once((own.to_string(), None))
                    .chain(models.iter().map(|(label, selection)| (label.clone(), Some(selection.clone()))));
                choices.fold(menu.scrollable(true), |menu, (label, selection)| {
                    let panel = panel.clone();
                    let on = selection.as_ref().map(|s| (s.service_id.clone(), s.model.clone())) == current;
                    menu.item(PopupMenuItem::new(label).checked(on).on_click(move |_, _, cx| {
                        panel.update(cx, |this, cx| this.agent_choose_model(selection.clone(), cx));
                    }))
                })
            });
        let claude = agent.base.as_deref().unwrap_or(&agent.id) == "claude";
        let aliases = chosen.filter(|_| claude).map(|chosen| {
            let ids: Vec<String> = choices
                .iter()
                .filter(|(_, s)| s.service_id == chosen.service_id && s.protocol == chosen.protocol)
                .map(|(_, s)| s.model.clone())
                .collect();
            div().flex().flex_row().flex_wrap().gap_1().children(ALIASES.map(|(slot, name)| {
                let current = chosen.overrides.get(slot).cloned();
                let shown = current.clone().unwrap_or_else(|| locale::text("Default").to_string());
                let (panel, ids) = (cx.entity(), ids.clone());
                let selector = format!("agent-agents-details-alias-{slot}");
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .small()
                    .outline()
                    .dropdown_caret(true)
                    .label(SharedString::from(format!("{name}: {shown}")))
                    .dropdown_menu(move |menu: PopupMenu, _, _| {
                        let choices = std::iter::once(None).chain(ids.iter().cloned().map(Some));
                        choices.fold(menu.scrollable(true), |menu, id| {
                            let panel = panel.clone();
                            let label = id.clone().map_or_else(|| locale::text("Default"), SharedString::from);
                            menu.item(PopupMenuItem::new(label).checked(id == current).on_click(move |_, _, cx| {
                                panel.update(cx, |this, cx| this.agent_choose_alias(slot, id.clone(), cx));
                            }))
                        })
                    })
            }))
        });
        let body = div().flex().flex_col().gap_1().child(div().flex().flex_row().child(pick)).children(aliases);
        Some(field("Provider:", "agent-agents-details-provider-field", body.into_any_element(), Some(hint), cx))
    }

    /// `catalog` with `agent` bound to `selection`; `None` when it already is.
    pub(super) fn bound(&self, agent: &str, selection: Option<&AiSelection>) -> Option<AiCatalog> {
        let catalog = self.provider_catalog()?;
        let key = format!("agent/{agent}");
        let parts = |s: &AiSelection| (s.service_id.clone(), s.model.clone(), s.protocol, s.overrides.clone());
        if catalog.bindings.get(&key).map(parts) == selection.map(parts) {
            return None;
        }
        let mut bindings = catalog.bindings.clone();
        match selection {
            Some(selection) => bindings.insert(key, selection.clone()),
            None => bindings.remove(&key),
        };
        Some(AiCatalog { revision: catalog.revision.clone(), services: catalog.services.clone(), bindings })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn names_and_models_of_a_provider() {
        let service = |name: &str| -> AiService {
            serde_json::from_value(serde_json::json!({
                "id": name, "name": name, "preset": "custom", "baseUrl": "https://example.org", "protocol": "gemini",
                "models": [], "openaiPath": "", "anthropicPath": "", "geminiPath": "", "timeoutSeconds": 12,
                "apiKey": null, "hasKey": false
            }))
            .unwrap()
        };
        let services = [service("OpenAI"), service("openai 2")];
        assert_eq!(free_name(&services, "OpenAI"), "OpenAI 3");
        assert_eq!(free_name(&services, "Ollama"), "Ollama");

        let mut saved = service("Gateway");
        saved.models = vec![
            AiModel { id: "b".into(), protocol: AiProtocol::Gemini, enabled: false },
            AiModel { id: "c".into(), protocol: AiProtocol::Anthropic, enabled: true },
        ];
        let models = models_of(" a \n\nb\na\nc", AiProtocol::Responses, &saved);
        let shown: Vec<_> = models.iter().map(|m| (m.id.as_str(), m.enabled, m.protocol)).collect();
        assert_eq!(
            shown,
            [
                ("a", true, AiProtocol::Responses),
                ("b", false, AiProtocol::Responses),
                ("c", true, AiProtocol::Anthropic)
            ]
        );
    }
}
