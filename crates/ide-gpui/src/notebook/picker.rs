//! Notebook-scoped kernel selection. Server discovery happens only on request.
use super::*;
use gpui_kit::component::input::{Input, InputState};
use ide_host::ops::notebook::JupyterServer;

pub(super) struct Picker {
    local: Entity<InputState>,
    url: Entity<InputState>,
    token: Entity<InputState>,
    interpreters: Vec<(String, String)>,
    servers: Vec<JupyterServer>,
    busy: bool,
    error: Option<String>,
}

fn local_choice(text: &str) -> Option<String> {
    let path = text.trim();
    (!path.is_empty() && !path.contains("://")).then(|| path.to_owned())
}

fn server_of(choice: Option<&str>) -> Option<&str> {
    let (base, _) = choice?.split_once('#')?;
    (base.starts_with("https://") || base.starts_with("http://")).then_some(base)
}

impl NotebookView {
    pub(super) fn toggle_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = &self.picker {
            if !p.busy {
                self.picker = None;
                window.focus(&self.focus, cx);
                cx.notify();
            }
            return;
        }
        if self.running || self.snapshot.is_none() {
            return;
        }
        let current = self.python.as_deref().and_then(local_choice).unwrap_or_default();
        let local = cx
            .new(|cx| InputState::new(window, cx).placeholder("Path to Python with ipykernel").default_value(current));
        local.update(cx, |input, cx| input.focus(window, cx));
        self.picker = Some(Picker {
            local,
            url: cx.new(|cx| InputState::new(window, cx).placeholder("Jupyter server URL")),
            token: cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Token (optional)")),
            interpreters: Vec::new(),
            servers: Vec::new(),
            busy: false,
            error: None,
        });
        cx.notify();
    }

    fn discover(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.picker.as_mut().filter(|p| !p.busy) else { return };
        p.busy = true;
        p.error = None;
        let task = self
            .backend
            .call_trusted(cx, |host, w| async move { Ok(crate::python::interpreter_options(&host, &w, "").await) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Some(p) = &mut this.picker {
                    p.busy = false;
                    match result {
                        Ok(items) if items.is_empty() => p.error = Some("No local interpreters detected".into()),
                        Ok(items) => p.interpreters = items,
                        Err(e) => p.error = Some(e.message),
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn servers(&mut self, add: bool, remove: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.picker.as_mut().filter(|p| !p.busy) else { return };
        let connect = if add {
            let url = p.url.read(cx).value().trim().to_owned();
            if url.contains(['?', '#', '@']) {
                p.error = Some("Enter the base URL only and use the separate token field".into());
                cx.notify();
                return;
            }
            let token = p.token.read(cx).value().to_string();
            p.token.update(cx, |s, cx| s.set_value("", window, cx));
            Some((url, token))
        } else {
            None
        };
        p.busy = true;
        p.error = None;
        let forget = remove.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            if let Some((url, token)) = connect {
                return Ok(vec![ops::notebook::jupyter_server_add(&host, &w, url, token).await?]);
            }
            if let Some(url) = remove {
                ops::notebook::jupyter_server_remove(&host, &w, url)?;
                return Ok(vec![]);
            }
            ops::notebook::jupyter_servers(&host, &w).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Some(p) = &mut this.picker {
                    p.busy = false;
                    match result {
                        Err(e) => p.error = Some(e.message),
                        Ok(items) if add => {
                            p.servers.retain(|s| !items.iter().any(|i| s.url == i.url));
                            p.servers.extend(items);
                        }
                        Ok(_) if forget.is_some() => p.servers.retain(|s| Some(&s.url) != forget.as_ref()),
                        Ok(items) => {
                            if items.is_empty() {
                                p.error = Some("No saved servers".into());
                            }
                            p.servers = items;
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn select_kernel(&mut self, choice: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.id() else { return };
        let Some(p) = self.picker.as_mut().filter(|p| !p.busy) else { return };
        if self.running {
            return;
        }
        if self.python == choice {
            self.toggle_picker(window, cx);
            return;
        }
        p.busy = true;
        let done = self.enqueue(After::StopKernel, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = done.await;
            this.update_in(cx, |this, window, cx| {
                if let Some(p) = &mut this.picker {
                    p.busy = false;
                }
                if let Ok(Some(Ok(snapshot))) = result
                    && this.id().as_ref() == Some(&id)
                {
                    this.python = choice;
                    this.apply(snapshot, window, cx);
                    this.picker = None;
                    window.focus(&this.focus, cx);
                    cx.emit(NotebookEvent::KernelGone(id));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn kernel_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.picker.as_ref()?;
        let busy = p.busy || self.running;
        let mut panel = div()
            .id("nb-picker")
            .overflow_y_scroll()
            .max_h(px(280.))
            .flex_shrink_0()
            .p_2()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.toggle_picker(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(div().child("Changing kernels stops the current session and clears its variables."))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        Button::new("nb-default")
                            .debug_selector(|| "nb-default".into())
                            .small()
                            .label("Project interpreter")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, w, cx| this.select_kernel(None, w, cx))),
                    )
                    .child(
                        Button::new("nb-detect")
                            .small()
                            .label("Find Python interpreters")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.discover(cx))),
                    )
                    .child(
                        Button::new("nb-dismiss")
                            .small()
                            .label("Close")
                            .disabled(p.busy)
                            .on_click(cx.listener(|this, _, w, cx| this.toggle_picker(w, cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .debug_selector(|| "nb-local".into())
                            .child(Input::new(&p.local).small().disabled(busy)),
                    )
                    .child(
                        Button::new("nb-use-local")
                            .debug_selector(|| "nb-use-local".into())
                            .small()
                            .label("Use path")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, w, cx| {
                                let Some(form) = this.picker.as_mut() else { return };
                                if let Some(path) = local_choice(&form.local.read(cx).value()) {
                                    this.select_kernel(Some(path), w, cx);
                                } else {
                                    form.error = Some("Enter a Python executable path".into());
                                    cx.notify();
                                }
                            })),
                    ),
            );
        for (i, (path, label)) in p.interpreters.iter().enumerate() {
            let path = path.clone();
            panel = panel.child(
                div().child(
                    Button::new(("nb-interpreter", i))
                        .small()
                        .label(label.clone())
                        .tooltip(path.clone())
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, w, cx| this.select_kernel(Some(path.clone()), w, cx))),
                ),
            );
        }
        panel = panel
            .child(
                div()
                    .mt_2()
                    .child("Jupyter Server · Connect saves the token. Remote execution sends code to this server."),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .flex_wrap()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(155.))
                            .debug_selector(|| "nb-server-url".into())
                            .child(Input::new(&p.url).small().disabled(busy)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(110.))
                            .debug_selector(|| "nb-server-token".into())
                            .child(Input::new(&p.token).small().disabled(busy)),
                    )
                    .child(
                        Button::new("nb-connect")
                            .debug_selector(|| "nb-connect".into())
                            .small()
                            .label("Connect")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, w, cx| this.servers(true, None, w, cx))),
                    )
                    .child(
                        Button::new("nb-saved")
                            .small()
                            .label("Refresh saved servers")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, w, cx| this.servers(false, None, w, cx))),
                    ),
            );
        if p.busy {
            panel = panel.child("Working…");
        }
        if let Some(error) = &p.error {
            panel = panel.child(div().text_color(theme::palette(cx).danger).child(error.clone()));
        }
        for (i, server) in p.servers.iter().enumerate() {
            let url = server.url.clone();
            let active = server_of(self.python.as_deref()) == Some(url.as_str());
            let mut row = div().flex().flex_wrap().gap_1().items_center().child(url.clone());
            if server.kernels.is_empty() {
                row = row.child("No kernels returned");
            }
            for (j, spec) in server.kernels.iter().enumerate() {
                let choice = format!("{}#{}", server.url, spec.name);
                row = row.child(
                    Button::new(SharedString::from(format!("nb-spec-{i}-{j}")))
                        .small()
                        .label(spec.display_name.clone())
                        .tooltip(spec.name.clone())
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, w, cx| this.select_kernel(Some(choice.clone()), w, cx))),
                );
            }
            panel = panel.child(
                row.child(
                    Button::new(("nb-forget", i))
                        .small()
                        .label("Forget")
                        .tooltip(if active { "Switch to another kernel first" } else { "Remove saved connection" })
                        .disabled(busy || active)
                        .on_click(cx.listener(move |this, _, w, cx| this.servers(false, Some(url.clone()), w, cx))),
                ),
            );
        }
        Some(panel.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::{local_choice, server_of};

    #[test]
    fn local_interpreters_preserve_environment_paths_and_exclude_servers() {
        assert_eq!(local_choice(" env one/bin/python ").as_deref(), Some("env one/bin/python"));
        assert!(local_choice("https://example.test/").is_none());
        assert_eq!(server_of(Some("https://example.test/k/#python3")), Some("https://example.test/k/"));
        assert_eq!(server_of(Some("./#work/venv/python")), None);
    }
}
