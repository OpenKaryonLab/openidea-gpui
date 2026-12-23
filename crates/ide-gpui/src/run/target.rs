//! Run on: the run target of a configuration, and what a Docker Compose configuration publishes and passes instead of
//! its target's ports and run options.

use super::*;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use ide_core::remote_settings::{RunTarget, RunTargetKind};
use ide_core::settings::Settings;
use ide_run::ComposeOverride;
use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub struct RunOn {
    /// `None` takes the default run target, `""` is this machine.
    target: Option<String>,
    /// The ports and options are the Compose target's.
    inherit: bool,
    pub ports: Entity<InputState>,
    pub options: Entity<InputState>,
    settings: Settings,
    /// Id and name of every target there is, the plugins' included.
    targets: Vec<(String, String)>,
}

impl RunOn {
    pub(super) fn new(
        base: Option<&RunConfig>,
        backend: &Backend,
        window: &mut Window,
        cx: &mut Context<ConfigForm>,
    ) -> Self {
        let settings = backend.effective();
        let mut targets: Vec<_> = settings
            .run_targets
            .iter()
            .map(|t| (t.id.clone(), if t.name.trim().is_empty() { t.id.clone() } else { t.name.trim().to_owned() }))
            .collect();
        if let (Ok(project), Some(host)) = (backend.host.project(&backend.window), backend.plugins()) {
            let plugins = host.run_targets(&project.root);
            targets.extend(plugins.into_iter().map(|t| (t.id, format!("{} ({})", t.target.name, t.plugin_name))));
        }
        let input = |window: &mut Window, cx: &mut Context<ConfigForm>| cx.new(|cx| InputState::new(window, cx));
        let mut this = Self {
            target: None,
            inherit: true,
            ports: input(window, cx),
            options: input(window, cx),
            settings,
            targets,
        };
        if let Some(base) = base {
            this.load(base, window, cx);
        }
        this
    }

    /// Shows what `config` holds.
    pub(super) fn load(&mut self, config: &RunConfig, window: &mut Window, cx: &mut App) {
        self.target = config.extras.target.clone();
        self.inherit = config.extras.compose_override.is_none();
        match &config.extras.compose_override {
            Some(own) => self.show(&own.clone(), window, cx),
            None => self.show_inherited(config, window, cx),
        }
    }

    fn show(&self, values: &ComposeOverride, window: &mut Window, cx: &mut App) {
        self.ports.update(cx, |s, cx| s.set_value(values.ports.join(", "), window, cx));
        self.options.update(cx, |s, cx| s.set_value(values.run_options.clone(), window, cx));
    }

    fn show_inherited(&self, config: &RunConfig, window: &mut Window, cx: &mut App) {
        let values = compose_target(config, &self.settings).map(declared);
        self.show(&values.unwrap_or(ComposeOverride { ports: Vec::new(), run_options: String::new() }), window, cx);
    }

    /// Writes the choice into the configuration the form describes.
    pub(super) fn write(&self, config: &mut RunConfig, cx: &App) {
        config.extras.target = self.target.clone();
        config.extras.compose_override = (!self.inherit).then(|| ComposeOverride {
            ports: split_ports(&self.ports.read(cx).value()),
            run_options: self.options.read(cx).value().trim().to_owned(),
        });
    }

    /// The choices: the value stored, its label.
    fn choices(&self) -> Vec<(Option<String>, String)> {
        let text = |t: &'static str| crate::locale::text(t).to_string();
        let mut choices = vec![(None, text("Default run target")), (Some(String::new()), text("Local machine"))];
        choices.extend(self.targets.iter().map(|(id, name)| (Some(id.clone()), name.clone())));
        if let Some(id) = self.target.as_ref().filter(|id| !choices.iter().any(|(c, _)| c.as_ref() == Some(id))) {
            choices.push((self.target.clone(), crate::locale::message("{name} (missing)", "name", id)));
        }
        choices
    }
}

fn split_ports(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .filter(|p| !p.is_empty())
        .map(String::from)
        .collect()
}

fn declared(target: &RunTarget) -> ComposeOverride {
    ComposeOverride { ports: target.ports.clone(), run_options: target.run_options.clone() }
}

/// The target `config` runs on: its own, else the interpreter's or the default one.
fn target_id<'a>(config: &'a RunConfig, settings: &'a Settings) -> Option<&'a str> {
    let id = config.extras.target.as_deref().or_else(|| ide_sdk::apply::run_target(config, settings));
    id.filter(|id| !id.is_empty())
}

fn compose_target<'a>(config: &RunConfig, settings: &'a Settings) -> Option<&'a RunTarget> {
    let id = target_id(config, settings)?;
    settings.run_targets.iter().find(|t| t.id == id && t.kind == RunTargetKind::Compose)
}

/// Whether the type starts a program of its own, which is what a target runs.
fn starts_a_program(kind: &str) -> bool {
    !matches!(kind, "compound" | "remote-debug" | "node-attach")
}

/// A host port, or an equally long range of them, published at a fixed place.
#[derive(Debug, PartialEq)]
struct Publication {
    first: u16,
    last: u16,
    /// `None` binds every address.
    address: Option<IpAddr>,
    protocol: String,
}

fn port_range(text: &str) -> Option<(u16, u16)> {
    let (first, last) = text.split_once('-').unwrap_or((text, text));
    let port = |t: &str| t.bytes().all(|b| b.is_ascii_digit()).then(|| t.parse::<u16>().ok()).flatten();
    let (first, last) = (port(first)?, port(last)?);
    (first > 0 && last >= first).then_some((first, last))
}

/// Reads `[address:]host:container[/protocol]`. `None` for what is malformed or gets its host port at the start of the
/// container: a lone container port, or a range of host ports for one container port.
fn publication(text: &str) -> Option<Publication> {
    let (binding, protocol) = text.trim().split_once('/').unwrap_or((text.trim(), ""));
    let protocol = if protocol.is_empty() { "TCP".to_owned() } else { protocol.to_ascii_uppercase() };
    if !matches!(protocol.as_str(), "TCP" | "UDP" | "SCTP") {
        return None;
    }
    // The ports are read from the right: an IPv6 address has colons of its own.
    let mut fields = binding.rsplitn(3, ':');
    let container = port_range(fields.next()?)?;
    let (first, last) = port_range(fields.next()?)?;
    if last - first != container.1 - container.0 {
        return None;
    }
    let address = match fields.next().unwrap_or_default() {
        "" => None,
        host => {
            let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
            Some(bare.parse::<IpAddr>().ok()?.to_canonical())
        }
    };
    Some(Publication { first, last, address, protocol })
}

fn addresses_overlap(a: Option<IpAddr>, b: Option<IpAddr>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return true };
    let any = |ip| ip == IpAddr::V4(Ipv4Addr::UNSPECIFIED) || ip == IpAddr::V6(Ipv6Addr::UNSPECIFIED);
    a == b || (a.is_ipv4() == b.is_ipv4() && (any(a) || any(b)))
}

/// The host ports `config` publishes that another configuration of the same Compose target publishes too, with the
/// names of those. Only what the configurations declare is compared: no Compose file and no Docker is asked.
fn overlaps(config: &RunConfig, all: &[RunConfig], settings: &Settings) -> BTreeMap<String, BTreeSet<String>> {
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let Some(target) = compose_target(config, settings) else { return found };
    let published = |c: &RunConfig| -> Vec<Publication> {
        let ports = c.extras.compose_override.as_ref().map_or(&target.ports, |o| &o.ports);
        ports.iter().filter_map(|p| publication(p)).collect()
    };
    let ports = published(config);
    let peers = all.iter().filter(|c| {
        c.id != config.id
            && !c.id.starts_with("template:")
            && starts_a_program(&c.kind)
            && target_id(c, settings) == Some(&target.id)
    });
    for peer in peers {
        for other in published(peer) {
            for port in &ports {
                let (first, last) = (port.first.max(other.first), port.last.min(other.last));
                if first <= last && port.protocol == other.protocol && addresses_overlap(port.address, other.address) {
                    let range = if first == last { first.to_string() } else { format!("{first}-{last}") };
                    found.entry(format!("{range}/{}", port.protocol)).or_default().insert(peer.name.clone());
                }
            }
        }
    }
    found
}

impl ConfigForm {
    /// The target the configuration names: `None` takes the default one, `""` is this machine.
    pub fn run_on(&self) -> Option<&str> {
        self.on.target.as_deref()
    }

    pub fn set_run_on(&mut self, target: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let before = target_id(&self.config(cx), &self.on.settings).map(str::to_owned);
        self.on.target = target;
        // Ports and options of its own belong to the target they were written for.
        let config = self.config(cx);
        if target_id(&config, &self.on.settings) != before.as_deref() {
            self.on.inherit = true;
        }
        if self.on.inherit {
            self.on.show_inherited(&config, window, cx);
        }
        cx.notify();
    }

    fn set_inherit(&mut self, inherit: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.on.inherit = inherit;
        if inherit {
            self.on.show_inherited(&self.config(cx), window, cx);
        }
        cx.notify();
    }

    /// The warnings under Published ports.
    pub fn port_warnings(&self, cx: &App) -> Vec<String> {
        if self.template {
            return Vec::new();
        }
        overlaps(&self.config(cx), &self.all, &self.on.settings)
            .into_iter()
            .map(|(port, names)| {
                let names = names.into_iter().collect::<Vec<_>>().join(", ");
                let text = crate::locale::message("Host port {port} is also published by {names}.", "port", &port);
                text.replace("{names}", &names)
            })
            .collect()
    }

    /// Run on, and under it what a Compose target publishes and passes.
    pub(super) fn target_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if !starts_a_program(&self.kind) {
            return Vec::new();
        }
        let p = *theme::palette(cx);
        let muted = cx.theme().muted_foreground;
        let row = |label: &'static str, field: AnyElement| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(130.)).flex_none().text_color(muted).child(crate::locale::text(label)))
                .child(div().flex_1().min_w_0().child(field))
        };
        let small = |text: String| div().pl(px(138.)).text_color(muted).text_size(metrics::fs_small()).child(text);
        let (choices, current) = (self.on.choices(), self.on.target.clone());
        let shown = choices.iter().find(|(id, _)| *id == current).map(|(_, l)| l.clone()).unwrap_or_default();
        let form = cx.entity();
        let picker = Button::new("cfg-run-on")
            .debug_selector(|| "cfg-run-on".into())
            .label(shown)
            .small()
            .outline()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu: PopupMenu, _, _| {
                for (id, label) in choices.clone() {
                    let form = form.clone();
                    let checked = id == current;
                    menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(move |_, window, cx| {
                        form.update(cx, |f, cx| f.set_run_on(id.clone(), window, cx));
                    }));
                }
                menu
            });
        let mut rows = vec![row("Run on", picker.into_any_element()).into_any_element()];
        if self.on.targets.is_empty() {
            let hint = "Add targets in Settings › Build, Execution, Deployment › Run Targets.";
            rows.push(small(crate::locale::text(hint).to_string()).into_any_element());
        }
        if compose_target(&self.config(cx), &self.on.settings).is_none() {
            return rows;
        }
        let inherit = self.on.inherit;
        rows.push(
            div()
                .pl(px(138.))
                .child(
                    div().debug_selector(|| "cfg-compose-inherit".into()).child(
                        Checkbox::new("cfg-compose-inherit")
                            .label(crate::locale::text("Inherit ports and run options from target"))
                            .checked(inherit)
                            .on_click(cx.listener(|this, on: &bool, window, cx| this.set_inherit(*on, window, cx))),
                    ),
                )
                .into_any_element(),
        );
        rows.push(
            row("Published ports", Input::new(&self.on.ports).disabled(inherit).into_any_element()).into_any_element(),
        );
        rows.extend(self.port_warnings(cx).into_iter().enumerate().map(|(i, text)| {
            div()
                .debug_selector(move || format!("cfg-port-warning-{i}"))
                .pl(px(138.))
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .text_size(metrics::fs_small())
                .child(icons::icon("warning", px(14.), cx))
                .child(div().flex_1().min_w_0().text_color(p.warning).child(text))
                .into_any_element()
        }));
        rows.push(
            row("Run options", Input::new(&self.on.options).disabled(inherit).into_any_element()).into_any_element(),
        );
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn config(id: &str, port: &str) -> RunConfig {
        let mut c: RunConfig = serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "kind": "shell", "command": "echo", "args": [], "env": {}, "cwd": null,
            "detected": false, "isTest": false, "debugAdapter": null
        }))
        .unwrap_or_else(|e| panic!("{e}"));
        c.extras.target = Some("stack".into());
        c.extras.compose_override = Some(ComposeOverride { ports: vec![port.into()], run_options: String::new() });
        c
    }

    fn settings() -> Settings {
        let target = RunTarget {
            kind: RunTargetKind::Compose,
            id: "stack".into(),
            ports: vec!["9000:90".into()],
            ..Default::default()
        };
        Settings { run_targets: vec![target], ..Default::default() }
    }

    fn overlap(a: &str, b: &str) -> Vec<String> {
        overlaps(&config("Green", a), &[config("Blue", b)], &settings()).into_keys().collect()
    }

    #[test]
    fn the_fixed_host_ports_two_configurations_share_are_found() {
        for (a, b, label) in [
            (":8080:80", "127.0.0.1:8080:8080", "8080/TCP"),
            ("127.0.0.1:8080:80/tcp", "8080:81", "8080/TCP"),
            ("0.0.0.0:53:55/udp", "127.0.0.1:53:53/udp", "53/UDP"),
            ("[::]:8080:80", "[::1]:8080:8000", "8080/TCP"),
            ("[::ffff:127.0.0.1]:80:80", "127.0.0.1:80:80", "80/TCP"),
            ("[::ffff:c000:201]:80:80", "192.0.2.1:80:80", "80/TCP"),
            ("80:80/", "80:80/tcp", "80/TCP"),
            ("[2001:0db8::1]:9:80/sctp", "2001:db8::1:9:90/sctp", "9/SCTP"),
            ("1-65535:1-65535", "65534-65535:11-12", "65534-65535/TCP"),
            ("127.0.0.1:8090-8099:80-89", "8090:1", "8090/TCP"),
        ] {
            assert_eq!(overlap(a, b), [label], "{a} {b}");
            assert_eq!(overlap(b, a), [label], "{b} {a}");
        }
    }

    #[test]
    fn distinct_malformed_and_dynamic_publications_do_not_overlap() {
        for (a, b) in [
            ("127.0.0.1:80:80", "127.0.0.2:80:80"),
            ("[::1]:80:80", "0.0.0.0:80:80"),
            ("[::ffff:127.0.0.1]:80:80", "[::]:80:80"),
            ("80:80", "81:80"),
            ("80:80", "80:80/udp"),
            ("81-83:11-13", "80:80"),
        ] {
            assert!(overlap(a, b).is_empty() && overlap(b, a).is_empty(), "{a} {b}");
        }
        for value in [
            "80",
            "80/tcp",
            "80-81",
            ":80",
            "127.0.0.1::80",
            "0:80",
            "80-90:80",
            "80-81:1-3",
            "81-80:2-1",
            "80:0",
            "80:65536",
            "65536:1",
            "80:1/http",
            "999.0.0.1:80:80",
            "[:::]:80:80",
            "[::1:80:80",
            "foo:80:80",
            "80:1/tcp/junk",
            "-1:80",
            "+1:80",
        ] {
            assert!(overlap(value, "1-65535:1-65535").is_empty(), "{value}");
        }
    }

    #[test]
    fn inherited_ports_count_and_other_targets_do_not() {
        let mut inherits = config("Blue", "");
        inherits.extras.compose_override = None;
        let mut elsewhere = config("Red", "9000:90");
        elsewhere.extras.target = Some(String::new());
        let found = overlaps(&config("Green", "9000:80"), &[inherits, elsewhere], &settings());
        assert_eq!(found, [("9000/TCP".to_owned(), ["Blue".to_owned()].into())].into());
    }
}
