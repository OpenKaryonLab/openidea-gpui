//! Credential prompts of `ssh`, `git` and `svn` child processes (`IdeEvent::Askpass`), shown one at a time in the
//! active window; prompts that arrive meanwhile wait in order. A password or text field, or Yes / No for a host
//! key; "Remember for this host" for git's HTTPS passwords, "Save passphrase" for its SSH keys.

use crate::backend::Backend;
use crate::dialog;
use crate::theme;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::event::AskpassKind;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub id: u64,
    pub prompt: String,
    pub kind: AskpassKind,
    /// The dialog offers to keep the answer (git HTTPS passwords and SSH key passphrases).
    pub remember: bool,
}

/// The dialog title: git asks for HTTPS credentials (a token as the password, too) as well as ssh, and svn's own
/// prompts (login, client certificate, an untrusted server certificate) come here as well.
pub fn title(kind: AskpassKind, prompt: &str) -> &'static str {
    let svn = [
        "Subversion ",
        "Client certificate ",
        "Passphrase for client certificate ",
        "Error validating server certificate ",
    ]
    .iter()
    .any(|p| prompt.starts_with(p))
        || prompt.ends_with("Store the password unencrypted?");
    let lower = prompt.to_ascii_lowercase();
    let https = lower.contains("https://") || lower.contains("http://");
    match kind {
        AskpassKind::Secret if https || svn => "Password",
        AskpassKind::Secret if is_passphrase(prompt) => "SSH Key Passphrase",
        AskpassKind::Secret => "SSH Password",
        _ if svn && kind == AskpassKind::Text && prompt.starts_with("Subversion username") => "Username",
        _ if svn => "Subversion",
        _ if https => "Username",
        _ => "SSH",
    }
}

/// `ssh` asks for the passphrase of a private key.
fn is_passphrase(prompt: &str) -> bool {
    ide_ssh::git_creds::prompt_key(prompt).is_some_and(|k| k.starts_with(ide_ssh::git_creds::SSH_KEY))
}

/// The prompts of a window and the field of the one shown.
pub struct Askpass {
    backend: Backend,
    queue: Vec<Prompt>,
    input: Entity<InputState>,
    /// The prompt the field was made for.
    input_for: Option<u64>,
    remember: bool,
    focus: FocusHandle,
    /// Where the focus was before the first prompt, given back when the last one is answered.
    restore: Option<FocusHandle>,
}

/// `Enter passphrase for key '…':` as ssh and the app's own SSH connections ask.
fn is_key_passphrase(prompt: &str) -> bool {
    prompt.trim_start().to_ascii_lowercase().starts_with("enter passphrase for")
}

impl Askpass {
    pub fn new(backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = Self::field(false, window, cx);
        // The dialog is drawn in the active window only, and a field that is not drawn loses the focus.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.focus_head(window, cx);
            }
        })
        .detach();
        Self {
            backend,
            queue: Vec::new(),
            input,
            input_for: None,
            remember: true,
            focus: cx.focus_handle(),
            restore: None,
        }
    }

    fn field(masked: bool, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let input = cx.new(|cx| InputState::new(window, cx).masked(masked));
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.ok(window, cx);
            }
        })
        .detach();
        input
    }

    pub fn queue(&self) -> &[Prompt] {
        &self.queue
    }

    pub fn current(&self) -> Option<&Prompt> {
        self.queue.first()
    }

    pub fn input(&self) -> &Entity<InputState> {
        &self.input
    }

    /// A prompt arrived; one already queued is not added again.
    pub fn push(&mut self, prompt: Prompt, window: &mut Window, cx: &mut Context<Self>) {
        if self.queue.iter().any(|p| p.id == prompt.id) {
            return;
        }
        if self.queue.is_empty() {
            self.restore = window.focused(cx);
        }
        self.queue.push(prompt);
        self.show_head(window, cx);
    }

    /// Prompt `id` was answered (here or in another window) or its process gave up.
    pub fn done(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.queue.len();
        self.queue.retain(|p| p.id != id);
        if self.queue.len() != before {
            self.show_head(window, cx);
        }
    }

    /// Readies the field for the oldest prompt, or gives the focus back once none is left.
    fn show_head(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.queue.first().map(|p| (p.id, p.kind)) {
            Some((id, kind)) if self.input_for != Some(id) => {
                self.input_for = Some(id);
                self.remember = true;
                self.input = Self::field(kind == AskpassKind::Secret, window, cx);
                self.focus_head(window, cx);
            }
            Some(_) => {}
            None => {
                self.input_for = None;
                if let Some(focus) = self.restore.take() {
                    window.focus(&focus, cx);
                }
            }
        }
        cx.notify();
    }

    /// The focus goes to the shown prompt: its field, or the dialog of a yes/no question.
    fn focus_head(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.current().map(|p| p.kind) {
            Some(AskpassKind::Confirm) => window.focus(&self.focus, cx),
            Some(_) => self.input.update(cx, |i, cx| i.focus(window, cx)),
            None => {}
        }
    }

    /// Sends `answer` for the shown prompt (`None`: cancelled); every window drops it.
    pub fn answer(&mut self, answer: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.queue.first().cloned() else { return };
        let remember = p.remember && self.remember;
        self.backend.answer_askpass(p.id, answer, remember);
        self.done(p.id, window, cx);
    }

    pub fn ok(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = self.current().map(|p| p.kind) else { return };
        if kind != AskpassKind::Confirm {
            let text = self.input.read(cx).value().to_string();
            self.answer(Some(text), window, cx);
        }
    }

    pub fn set_remember(&mut self, on: bool, cx: &mut Context<Self>) {
        self.remember = on;
        cx.notify();
    }
}

impl Render for Askpass {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(p) = self.current().cloned() else { return div().into_any_element() };
        let palette = *theme::palette(cx);
        let button = |id: &'static str, label: &'static str, primary: bool| {
            Button::new(id)
                .debug_selector(move || id.to_owned())
                .small()
                .label(crate::locale::text(label))
                .when(primary, |b| b.primary())
        };
        let cancel = button("askpass-cancel", "Cancel", false)
            .on_click(cx.listener(|this, _, window, cx| this.answer(None, window, cx)))
            .into_any_element();
        let (body, buttons) = if p.kind == AskpassKind::Confirm {
            let yes = button("askpass-yes", "Yes", true)
                .on_click(cx.listener(|this, _, window, cx| this.answer(Some("yes".into()), window, cx)));
            let no = button("askpass-no", "No", false)
                .on_click(cx.listener(|this, _, window, cx| this.answer(Some("no".into()), window, cx)));
            let body = div().debug_selector(|| "askpass-prompt".to_owned()).whitespace_normal().child(p.prompt.clone());
            (body, vec![cancel, no.into_any_element(), yes.into_any_element()])
        } else {
            let ok = button("askpass-ok", "OK", true).on_click(cx.listener(|this, _, window, cx| this.ok(window, cx)));
            let body = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().debug_selector(|| "askpass-prompt".to_owned()).whitespace_normal().child(p.prompt.clone()))
                .child(div().debug_selector(|| "askpass-input".to_owned()).child(Input::new(&self.input).small()))
                .when(p.remember, |d| {
                    d.child(
                        div().debug_selector(|| "askpass-remember".to_owned()).child(
                            Checkbox::new("askpass-remember")
                                .label(crate::locale::text(if is_passphrase(&p.prompt) {
                                    "Save passphrase"
                                } else {
                                    "Remember for this host"
                                }))
                                .checked(self.remember)
                                .on_click(cx.listener(|this, on: &bool, _, cx| this.set_remember(*on, cx))),
                        ),
                    )
                })
                .text_color(palette.fg);
            (body, vec![cancel, ok.into_any_element()])
        };
        let me = cx.weak_entity();
        dialog::modal(
            "askpass",
            title(p.kind, &p.prompt),
            px(if p.kind == AskpassKind::Confirm { 480. } else { 440. }),
            &self.focus,
            body,
            buttons,
            move |window, cx| {
                me.update(cx, |this, cx| this.answer(None, window, cx)).ok();
            },
            cx,
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_title_says_who_asks() {
        assert_eq!(title(AskpassKind::Secret, "git@github.com's password: "), "SSH Password");
        assert_eq!(title(AskpassKind::Secret, "Enter passphrase for key '/u/.ssh/id': "), "SSH Key Passphrase");
        assert_eq!(title(AskpassKind::Secret, "Password for 'https://me@github.com': "), "Password");
        assert_eq!(title(AskpassKind::Text, "Username for 'https://github.com': "), "Username");
        assert_eq!(title(AskpassKind::Confirm, "Are you sure you want to continue connecting (yes/no)? "), "SSH");
        assert_eq!(title(AskpassKind::Text, "Subversion username for <svn://x>:"), "Username");
        assert_eq!(title(AskpassKind::Secret, "Subversion password for 'me':"), "Password");
        assert_eq!(title(AskpassKind::Confirm, "Error validating server certificate for 'x'"), "Subversion");
    }
}
