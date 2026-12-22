//! Change Limits… of a running dev container: its CPU and memory limits, applied at once and kept on this machine
//! for the next start; `devcontainer.json` and Compose files are never written.

use super::*;
use crate::locale;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use ide_host::ops::devcontainer::DevContainerResourceStatus;
use ide_workspace::devcontainer::{format_cpus, format_memory_bytes};

const GIB: f64 = 1024. * 1024. * 1024.;

/// The dev container whose limits change, as its labels name it.
#[derive(Clone, Debug, PartialEq)]
pub struct DevContainer {
    pub id: String,
    pub name: String,
    folder: String,
    config: String,
}

impl DevContainer {
    /// `container` when it is a running dev container.
    pub fn of(container: &DockerContainer) -> Option<Self> {
        let label = |name: &str| container.labels.get(name).filter(|v| !v.trim().is_empty()).cloned();
        let folder = label("devcontainer.local_folder").filter(|_| container.running())?;
        let config = label("devcontainer.config_file").unwrap_or_default();
        Some(Self { id: container.id.clone(), name: container.name.clone(), folder, config })
    }
}

/// A positive number, or nothing for no limit.
fn number(text: &str) -> Result<Option<f64>, String> {
    let text = text.trim().replace(',', ".");
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<f64>() {
        Ok(n) if n.is_finite() && n > 0. => Ok(Some(n)),
        _ => Err(locale::message("{value} is not a number above 0", "value", &text)),
    }
}

fn gigabytes(bytes: u64) -> String {
    let text = format!("{:.2}", bytes as f64 / GIB);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

pub struct LimitsDialog {
    backend: Backend,
    container: DevContainer,
    pub cpus: Entity<InputState>,
    pub memory: Entity<InputState>,
    pub status: Option<DevContainerResourceStatus>,
    pub error: Option<String>,
    busy: bool,
    focus: FocusHandle,
}

/// The dialog is done.
pub struct Closed;

impl EventEmitter<Closed> for LimitsDialog {}

impl LimitsDialog {
    pub fn new(backend: Backend, container: DevContainer, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let no_limit = locale::text("No limit");
        let cpus = cx.new(|cx| InputState::new(window, cx).placeholder(no_limit.clone()));
        let memory = cx.new(|cx| InputState::new(window, cx).placeholder(no_limit));
        for input in [&cpus, &memory] {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.apply(window, cx);
                }
            })
            .detach();
        }
        cpus.update(cx, |i, cx| i.focus(window, cx));
        let this =
            Self { backend, container, cpus, memory, status: None, error: None, busy: true, focus: cx.focus_handle() };
        let c = this.container.clone();
        let task = this.backend.call_trusted(cx, move |host, _| async move {
            ops::docker::docker_devcontainer_status(&host, DockerEndpoint::Default, c.folder, c.config, Some(c.id))
                .await
        });
        this.answer(task, false, window, cx);
        this
    }

    fn answer(
        &self,
        task: Task<ide_core::IdeResult<DevContainerResourceStatus>>,
        applied: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    // A removal that waits for a rebuild is said before the dialog closes.
                    Ok(status) if applied && status.pending_limit_removal.is_none() => cx.emit(Closed),
                    Ok(status) => {
                        let limits = &status.limits;
                        let cpus = limits.cpus.map(|c| c.to_string()).unwrap_or_default();
                        let memory = limits.memory_bytes.map(gigabytes).unwrap_or_default();
                        this.cpus.update(cx, |i, cx| i.set_value(cpus, window, cx));
                        this.memory.update(cx, |i, cx| i.set_value(memory, window, cx));
                        this.status = Some(status);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let limits = number(&self.cpus.read(cx).value())
            .and_then(|cpus| Ok((cpus, number(&self.memory.read(cx).value())?.map(|gb| (gb * GIB).round() as u64))));
        match limits {
            Ok((cpus, memory)) => self.set(cpus, memory, window, cx),
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }

    fn set(&mut self, cpus: Option<f64>, memory: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.status.is_none() {
            return;
        }
        (self.busy, self.error) = (true, None);
        let c = self.container.clone();
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            let id = Some(c.id);
            ops::docker::docker_devcontainer_set_limits(
                &host,
                DockerEndpoint::Default,
                c.folder,
                c.config,
                id,
                cpus,
                memory,
            )
            .await
        });
        self.answer(task, true, window, cx);
        cx.notify();
    }

    /// What the container uses now, what its configuration asks for, and a removal that waits for a rebuild.
    fn notes(&self) -> Vec<String> {
        let Some(status) = &self.status else {
            let reading = self.error.is_none().then(|| locale::text("Reading the container\u{2026}").to_string());
            return reading.into_iter().collect();
        };
        let mut notes = Vec::new();
        if let Some(usage) = &status.usage {
            let args = [("cpu", usage.cpu_perc.as_str()), ("memory", usage.mem_usage.as_str())];
            notes.push(locale::messages("Used now: CPU {cpu}, memory {memory}", &args));
        }
        if let Some(configured) = &status.configured_limits {
            let none = locale::text("no limit").to_string();
            let cpus = configured.cpus.map_or(none.clone(), format_cpus);
            let memory = configured.memory_bytes.map_or(none, format_memory_bytes);
            let args = [("cpu", cpus.as_str()), ("memory", memory.as_str())];
            notes.push(locale::messages("In the project's configuration: {cpu}, {memory}", &args));
        }
        if status.pending_limit_removal.is_some() {
            notes.push(locale::text("The removed limit stays until the container is built again.").to_string());
        }
        notes
    }
}

impl Focusable for LimitsDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for LimitsDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let ready = !self.busy && self.status.is_some();
        let field = |id: &'static str, label: &'static str, input: &Entity<InputState>| {
            div()
                .debug_selector(move || id.into())
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(120.)).flex_none().child(locale::text(label)))
                .child(div().flex_1().min_w_0().child(Input::new(input).small().aria_label(locale::text(label))))
        };
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .text_size(metrics::fs_ui())
            .child(field("limits-cpus", "CPUs", &self.cpus))
            .child(field("limits-memory", "Memory (GB)", &self.memory))
            .children(self.notes().into_iter().map(|note| crate::dialog::hint(note, cx)))
            .when_some(self.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "limits-error".into()).text_color(p.danger).child(e))
            });
        let kept = self.status.as_ref().is_some_and(|s| s.local_override.is_some());
        let mut buttons = vec![
            Button::new("limits-cancel")
                .debug_selector(|| "limits-cancel".into())
                .small()
                .label(locale::text("Close"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed)))
                .into_any_element(),
            Button::new("limits-apply")
                .debug_selector(|| "limits-apply".into())
                .small()
                .primary()
                .label(locale::text("Apply"))
                .disabled(!ready)
                .on_click(cx.listener(|this, _, window, cx| this.apply(window, cx)))
                .into_any_element(),
        ];
        if kept {
            let remove = Button::new("limits-remove")
                .debug_selector(|| "limits-remove".into())
                .small()
                .label(locale::text("Remove Limits"))
                .disabled(!ready)
                .on_click(cx.listener(|this, _, window, cx| this.set(None, None, window, cx)));
            buttons.insert(0, remove.into_any_element());
        }
        let me = cx.weak_entity();
        crate::dialog::modal(
            "limits-dialog",
            locale::message("Limits of {name}", "name", &self.container.name),
            px(420.),
            &self.focus,
            body,
            buttons,
            move |_, cx| {
                me.update(cx, |_, cx| cx.emit(Closed)).ok();
            },
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn limits_are_read_as_typed() {
        assert_eq!(number(" "), Ok(None));
        assert_eq!(number("1,5"), Ok(Some(1.5)));
        assert!(number("0").is_err() && number("-1").is_err() && number("two").is_err());
        assert_eq!(gigabytes(4 << 30), "4");
        assert_eq!(gigabytes(1536 << 20), "1.5");
    }
}
