//! Create Container\u{2026} of an image: its name, ports, mounts, environment, command and further options of `docker run`,
//! which runs in a Terminal tab.

use super::*;
use crate::locale;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use ide_run::import::split_args;

const FIELDS: [(&str, &str); 6] = [
    ("Container name", ""),
    ("Bind ports", "8080:80, 5005:5005"),
    ("Bind mounts", "./data:/data; cache:/root/.cache"),
    ("Container environment", "KEY=value; OTHER=value"),
    ("Command", "The image's default"),
    ("Run options", "e.g. --rm --network host"),
];

/// The name derived from the image (`team/my-app:latest`: `my-app`), numbered when a container already has it.
fn free_name(image: &str, taken: &[String]) -> String {
    let name = image.split('@').next().unwrap_or_default().rsplit('/').next().unwrap_or_default();
    let name = name.split(':').next().unwrap_or_default();
    let name = name.trim_start_matches(['-', '_', '.']);
    let base = if name.is_empty() { "container" } else { name };
    let free = |n: &String| !taken.contains(n);
    (1..).map(|n| if n == 1 { base.to_owned() } else { format!("{base}-{n}") }).find(free).unwrap_or_default()
}

/// Why `name` can't be a container's name, if it can't.
fn name_error(name: &str, taken: &[String]) -> Option<String> {
    let start = name.starts_with(|c: char| c.is_ascii_alphanumeric());
    let rest = name.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
    if !start || !rest || name.len() < 2 {
        return Some(
            locale::text("Use at least two letters, digits, '_', '.' or '-', starting with a letter or digit")
                .to_string(),
        );
    }
    taken.iter().any(|t| t == name).then(|| locale::message("A container named {name} already exists", "name", name))
}

/// The arguments of `docker` for what was entered, in the order of [`FIELDS`].
fn run_args(image: &str, values: &[String]) -> Vec<String> {
    let [name, ports, mounts, env, command, options] = values else { return Vec::new() };
    let list = |text: &str, separators: &[char]| -> Vec<String> {
        text.split(|c| separators.contains(&c)).map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
    };
    let mut args = vec!["run".to_owned(), "-d".into(), "--name".into(), name.trim().to_owned()];
    let options_of = [("-p", list(ports, &[',', ';', ' '])), ("-v", list(mounts, &[';'])), ("-e", list(env, &[';']))];
    for (flag, values) in options_of {
        args.extend(values.into_iter().flat_map(|v| [flag.to_owned(), v]));
    }
    args.extend(split_args(options));
    args.push(image.to_owned());
    args.extend(split_args(command));
    args
}

pub struct CreateDialog {
    image: String,
    taken: Vec<String>,
    inputs: Vec<Entity<InputState>>,
    focus: FocusHandle,
}

pub enum CreateEvent {
    Closed,
    /// The name of the container and the arguments of `docker`.
    Run(String, Vec<String>),
}

impl EventEmitter<CreateEvent> for CreateDialog {}

impl CreateDialog {
    pub fn new(image: String, taken: Vec<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = free_name(&image, &taken);
        let inputs: Vec<_> = FIELDS
            .iter()
            .enumerate()
            .map(|(i, (_, hint))| {
                let value = if i == 0 { name.clone() } else { String::new() };
                cx.new(|cx| InputState::new(window, cx).placeholder(locale::text(hint)).default_value(value))
            })
            .collect();
        for input in &inputs {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => this.run(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            })
            .detach();
        }
        inputs[0].update(cx, |i, cx| i.focus(window, cx));
        Self { image, taken, inputs, focus: cx.focus_handle() }
    }

    pub fn input(&self, at: usize) -> &Entity<InputState> {
        &self.inputs[at]
    }

    fn error(&self, cx: &App) -> Option<String> {
        name_error(self.inputs[0].read(cx).value().trim(), &self.taken)
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.error(cx).is_some() {
            return;
        }
        let values: Vec<String> = self.inputs.iter().map(|i| i.read(cx).value().to_string()).collect();
        cx.emit(CreateEvent::Run(values[0].trim().to_owned(), run_args(&self.image, &values)));
    }
}

impl Focusable for CreateDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CreateDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let error = self.error(cx);
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .text_size(metrics::fs_ui())
            .children(FIELDS.iter().zip(&self.inputs).enumerate().map(|(i, ((label, _), input))| {
                let label = locale::text(label);
                div()
                    .debug_selector(move || format!("svc-create-{i}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(150.)).flex_none().child(label.clone()))
                    .child(div().flex_1().min_w_0().child(Input::new(input).small().aria_label(label)))
            }))
            .when_some(error.clone(), |d, e| {
                d.child(div().debug_selector(|| "svc-create-error".into()).text_color(p.danger).child(e))
            });
        let buttons = vec![
            Button::new("svc-create-cancel")
                .debug_selector(|| "svc-create-cancel".into())
                .small()
                .label(locale::text("Cancel"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(CreateEvent::Closed)))
                .into_any_element(),
            Button::new("svc-create-run")
                .debug_selector(|| "svc-create-run".into())
                .small()
                .primary()
                .label(locale::text("Run"))
                .disabled(error.is_some())
                .on_click(cx.listener(|this, _, _, cx| this.run(cx)))
                .into_any_element(),
        ];
        let me = cx.weak_entity();
        crate::dialog::modal(
            "svc-create",
            locale::message("Create Container from {image}", "image", &self.image),
            px(480.),
            &self.focus,
            body,
            buttons,
            move |_, cx| {
                me.update(cx, |_, cx| cx.emit(CreateEvent::Closed)).ok();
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
    fn a_container_gets_a_free_name_of_its_image() {
        assert_eq!(free_name("registry.example.com:5000/team/my-app:1.0", &[]), "my-app");
        assert_eq!(free_name("nginx@sha256:ab", &["nginx".into(), "nginx-2".into()]), "nginx-3");
        assert!(name_error("web", &[]).is_none());
        assert!(name_error("web", &["web".into()]).is_some());
        for wrong in ["", "a", "-web", "my web"] {
            assert!(name_error(wrong, &[]).is_some(), "{wrong}");
        }
    }

    #[test]
    fn what_was_entered_becomes_the_arguments_of_docker_run() {
        let values = ["web ", "8080:80, 5005:5005", "./my data:/data; c:/c", "A=1 2; B=", "sh -c 'echo hi'", "--rm"];
        let values: Vec<String> = values.map(String::from).to_vec();
        assert_eq!(
            run_args("nginx:1", &values).join("|"),
            "run|-d|--name|web|-p|8080:80|-p|5005:5005|-v|./my data:/data|-v|c:/c|-e|A=1 2|-e|B=|--rm|nginx:1|sh|-c|echo hi"
        );
    }
}
