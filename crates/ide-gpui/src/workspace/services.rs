//! What the Services window leaves to the workspace: prompts, dialogs, terminals and notifications.

use super::*;
use crate::locale;
use crate::services::ServicesEvent as E;
use crate::services::create::{CreateDialog, CreateEvent};
use crate::services::image::PullImage;

/// The last command run with Exec\u{2026}, offered again.
const EXEC_KEY: &str = "docker-exec-command";

impl Workspace {
    pub(super) fn services_event(&mut self, event: &E, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.services_panel();
        match event.clone() {
            E::ChangeLimits(container) => self.change_container_limits(container, window, cx),
            E::Terminal { title, program, args } => {
                self.show_tool(ToolId::Terminal, cx);
                self.in_terminal_window(window, cx, move |t, window, cx| {
                    t.command_tab(title, program, args, window, cx)
                })
            }
            E::Push(image) => {
                let body = "Push as, e.g. registry.example.com/team/app:1.0".into();
                let source = image.clone();
                self.ask_name("Push Image", body, image, "Push", window, cx, move |name, cx| {
                    panel.update(cx, |p, cx| p.push(source, name, cx))
                })
            }
            E::Pull(image, platform) => {
                let body = match &platform {
                    Some(p) => locale::message("Image to pull for {platform}, e.g. postgres:16", "platform", p),
                    None => "Image to pull, e.g. postgres:16 or ghcr.io/org/app:latest".into(),
                };
                self.ask_name("Pull Image", body, image, "Pull", window, cx, move |name, cx| {
                    panel.update(cx, |p, cx| p.pull(name, platform, cx))
                })
            }
            E::Exec(id) => {
                let Some(name) = panel.read(cx).container(&id).map(|c| c.name.clone()) else { return };
                let data = self.backend.dirs.data.clone();
                let last = crate::session::ui_load::<String>(&data, EXEC_KEY).unwrap_or_default();
                let body = locale::message("Command to run in {name}, e.g. ls -la /tmp", "name", &name);
                let prompt = Prompt {
                    title: "Run Command in Container".into(),
                    body,
                    input: Some(last),
                    choices: vec![
                        Choice::new("Run", move |command, _, cx| {
                            let Some(command) = command.filter(|c| !c.trim().is_empty()) else { return };
                            // As in a shell, a leading space keeps the command (a password in it) out of the history.
                            if !command.starts_with(char::is_whitespace) {
                                crate::session::ui_store(&data, EXEC_KEY, &command.trim());
                            }
                            panel.update(cx, |p, cx| p.exec(&id, &command, cx))
                        })
                        .primary(),
                        Choice::cancel(),
                    ],
                };
                self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx))
            }
            E::Scale(service, now) => {
                let title = locale::message("Scale {name}", "name", &service.service);
                let me = cx.entity();
                self.ask_name(&title, "Number of containers:".into(), now.to_string(), "Scale", window, cx, {
                    // Not 0: a service without containers is gone from the tree, and could not be scaled back.
                    move |count, cx| match count.parse::<u32>().ok().filter(|n| (1..=9999).contains(n)) {
                        Some(count) => panel.update(cx, |p, cx| p.scale(service, count, cx)),
                        None => {
                            let text = locale::message("{value} is not a number from 1 to 9999", "value", &count);
                            me.update(cx, |w, cx| w.notify(Level::Error, text, cx))
                        }
                    }
                })
            }
            E::Create(image, taken) => {
                let restore = window.focused(cx);
                let view = cx.new(|cx| CreateDialog::new(image, taken, window, cx));
                cx.subscribe_in(&view, window, move |this, _, event: &CreateEvent, window, cx| {
                    this.close_dialog(window, cx);
                    if let CreateEvent::Run(name, args) = event {
                        panel.update(cx, |p, cx| p.docker_terminal(name.clone(), args.clone(), cx));
                    }
                })
                .detach();
                self.show_dialog(view.into(), None, window, cx);
                self.deploy_restore = restore;
            }
            E::Notify(level, text) => self.notify(level, text, cx),
        }
    }

    /// Asks for a name, starting from `value`; an empty one does nothing.
    #[allow(clippy::too_many_arguments)]
    fn ask_name(
        &mut self,
        title: &str,
        body: String,
        value: String,
        label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl FnOnce(String, &mut App) + 'static,
    ) {
        let answer = move |name: Option<String>, _: &mut Window, cx: &mut App| {
            if let Some(name) = name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()) {
                run(name, cx)
            }
        };
        let choices = vec![Choice::new(label, answer).primary(), Choice::cancel()];
        let prompt = Prompt { title: title.into(), body, input: Some(value), choices };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx))
    }

    /// Pull Docker Image from an editor: the Services window shows the progress; a name the file does not settle is
    /// asked for.
    pub fn pull_image(&mut self, image: &PullImage, window: &mut Window, cx: &mut Context<Self>) {
        self.open_tool(ToolId::Services, window, cx);
        let (reference, platform) = (image.reference.clone(), image.platform.clone());
        if image.resolved {
            self.services_panel().update(cx, |p, cx| p.pull(reference, platform, cx));
        } else {
            self.services_event(&E::Pull(reference, platform), window, cx);
        }
    }
}
