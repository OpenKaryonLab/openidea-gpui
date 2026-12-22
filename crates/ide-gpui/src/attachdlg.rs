//! Run › Attach to Process: the user's processes a debugger can attach to, filtered by what is typed, with the ones
//! attached to before at the top. The list is read again every two seconds, so a process that exits leaves it.

use crate::backend::Backend;
use crate::debug::Debugger;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_dap::LaunchConfig;
use ide_dap::attach::{AttachKind, AttachableProcess};
use ide_host::ops;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

const POLL: Duration = Duration::from_secs(2);

/// What a kind of process is tagged with in the list.
pub fn tag(kind: AttachKind) -> &'static str {
    match kind {
        AttachKind::Unity => "Unity",
        AttachKind::Java => "Java",
        AttachKind::Node => "Node.js",
        AttachKind::Python => "Python",
        AttachKind::Dotnet => ".NET",
        AttachKind::Go => "Go",
        AttachKind::Native => "Native",
    }
}

/// The `attach` request for a listed process, with the arguments its debugger takes.
pub fn launch(p: &AttachableProcess, cwd: Option<&Path>) -> LaunchConfig {
    let extra = match (p.kind, p.port) {
        (AttachKind::Go, _) => json!({ "mode": "local", "processId": p.pid }),
        (AttachKind::Python, Some(port)) => {
            let server = match p.host.as_deref() {
                Some(host) if host.contains(':') && !host.starts_with('[') => json!(format!("[{host}]:{port}")),
                Some(host) => json!(format!("{host}:{port}")),
                None => json!(port),
            };
            json!({ "debugServer": server, "justMyCode": true })
        }
        (AttachKind::Python | AttachKind::Dotnet, _) => json!({ "processId": p.pid, "justMyCode": true }),
        (AttachKind::Node, Some(port)) => {
            let host = p.host.clone().unwrap_or_else(|| "127.0.0.1".into());
            json!({ "type": "pwa-node", "address": host, "port": port, "continueOnAttach": true })
        }
        (AttachKind::Node, None) => {
            json!({ "type": "pwa-node", "processId": p.pid.to_string(), "continueOnAttach": true })
        }
        (AttachKind::Java, port) => {
            json!({ "hostName": p.host.clone().unwrap_or_else(|| "localhost".into()), "port": port })
        }
        (AttachKind::Native, _) => json!({ "pid": p.pid }),
        // A Unity 7 Editor runs on CoreCLR; `unity-debug` finds an older one by the name.
        (AttachKind::Unity, _) if p.adapter == "netcoredbg" => json!({ "processId": p.pid, "justMyCode": true }),
        (AttachKind::Unity, _) => {
            json!({ "name": format!("Unity Editor ({})", p.pid), "__exceptionOptions": [] })
        }
    };
    LaunchConfig {
        name: format!("{} ({})", p.name, p.pid),
        adapter: p.adapter.clone(),
        request: "attach".into(),
        program: None,
        args: Vec::new(),
        cwd: cwd.map(Into::into),
        env: BTreeMap::new(),
        extra_json: Some(extra.to_string()),
    }
}

/// `launch` for a JVM, with the port of the java-debug adapter that talks to it, the project it belongs to and the
/// time the attach may take.
pub fn with_debug_server(launch: LaunchConfig, server: u16, project: Option<String>) -> LaunchConfig {
    let mut extra = json!({"debugServer": server, "timeout": 30_000});
    if let Some(project) = project {
        extra["projectName"] = json!(project);
    }
    with_extra(launch, extra)
}

/// `launch` for a JVM through the Java analyzer's adapter, which finds its project by the root.
pub fn with_analyzer(mut launch: LaunchConfig, root: &Path) -> LaunchConfig {
    launch.adapter = crate::javadebug::JAVA_ANALYZER.into();
    with_extra(launch, json!({"projectRoot": root, "timeout": 30_000}))
}

fn with_extra(mut launch: LaunchConfig, more: serde_json::Value) -> LaunchConfig {
    let mut extra: serde_json::Value =
        launch.extra_json.as_deref().and_then(|j| serde_json::from_str(j).ok()).unwrap_or_else(|| json!({}));
    for (k, v) in more.as_object().into_iter().flatten() {
        extra[k] = v.clone();
    }
    launch.extra_json = Some(extra.to_string());
    launch
}

/// The processes whose name, pid or command line holds `query` (case ignored), the ones named in `recent` first in
/// that order, the newest of a name first.
pub fn visible<'a>(all: &'a [AttachableProcess], query: &str, recent: &[String]) -> Vec<&'a AttachableProcess> {
    let q = query.trim().to_lowercase();
    let mut out: Vec<&AttachableProcess> = all
        .iter()
        .filter(|p| {
            q.is_empty()
                || p.name.to_lowercase().contains(&q)
                || p.command_line.to_lowercase().contains(&q)
                || p.pid.to_string() == q
        })
        .collect();
    let rank = |p: &AttachableProcess| recent.iter().position(|r| *r == p.name).unwrap_or(usize::MAX);
    // Stable: the others keep the host's order (by kind, then name).
    out.sort_by_key(|p| {
        let r = rank(p);
        (r, std::cmp::Reverse(if r < usize::MAX { p.pid } else { 0 }))
    });
    out
}

/// The row to select after the list changed from `old` to `new`: the one holding the process selected before,
/// none when it left, so Enter never attaches to a process the user did not pick.
fn reselect(old: &[AttachableProcess], selected: Option<usize>, new: &[AttachableProcess]) -> Option<usize> {
    let Some(p) = selected.and_then(|i| old.get(i)) else { return selected.map(|_| 0) };
    new.iter().position(|n| n.pid == p.pid)
}

/// The Unity Editors the project can attach to, listed by Unity's debugger; none outside a Unity project.
async fn unity_editors(host: &ide_host::Host, w: &str) -> ide_core::IdeResult<Vec<AttachableProcess>> {
    let Some(project) = host.project(w).ok().filter(|_| host.require_trust(w).is_ok()) else { return Ok(Vec::new()) };
    let root = project.root.clone();
    if !host.blocking(move || Ok(ide_workspace::unity::is_project(&root))).await? {
        return Ok(Vec::new());
    }
    ops::debug::debug_unity_processes(host, w).await
}

pub struct AttachDialog {
    debugger: Entity<Debugger>,
    filter: Entity<InputState>,
    all: Vec<AttachableProcess>,
    loaded: bool,
    error: Option<String>,
    selected: Option<usize>,
    _poll: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl AttachDialog {
    pub fn new(debugger: Entity<Debugger>, backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter by name, pid or command line"));
        let subscriptions =
            vec![cx.subscribe_in(&filter, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.selected = Some(0);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(i) = this.selected {
                        this.attach(i, window, cx);
                    }
                }
                _ => {}
            })];
        let poll = cx.spawn(async move |this, cx| {
            // Listing Unity Editors starts Unity's debugger, so not on every round.
            let (mut unity, mut unity_error, mut round) = (Vec::new(), None, 0_u32);
            loop {
                if round.is_multiple_of(5) {
                    let editors = this
                        .update(cx, |_, cx| backend.call(cx, |host, w| async move { unity_editors(&host, &w).await }));
                    let Ok(editors) = editors else { return };
                    (unity, unity_error) = match editors.await {
                        Ok(found) => (found, None),
                        Err(e) => (Vec::new(), Some(e.message)),
                    };
                }
                round += 1;
                let list = this.update(cx, |_, cx| {
                    backend.call(cx, |_, _| async move { ops::debug::debug_attachable_processes().await })
                });
                let Ok(list) = list else { return };
                let result = list.await;
                let alive = this
                    .update(cx, |this, cx| {
                        let before = this.rows(cx);
                        match result {
                            Ok(mut all) => {
                                all.retain(|p| unity.iter().all(|u: &AttachableProcess| u.pid != p.pid));
                                all.splice(0..0, unity.iter().cloned());
                                (this.all, this.error) = (all, unity_error.clone());
                            }
                            Err(e) => this.error = Some(e.message),
                        }
                        this.selected = reselect(&before, this.selected, &this.rows(cx));
                        this.loaded = true;
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    return;
                }
                cx.background_executor().timer(POLL).await;
            }
        });
        Self {
            debugger,
            filter,
            all: Vec::new(),
            loaded: false,
            error: None,
            selected: Some(0),
            _poll: poll,
            _subscriptions: subscriptions,
        }
    }

    /// The rows shown now.
    pub fn query(&self, cx: &App) -> String {
        self.filter.read(cx).value().to_string()
    }

    pub fn rows(&self, cx: &App) -> Vec<AttachableProcess> {
        let recent = self.debugger.read(cx).attach_history();
        visible(&self.all, &self.filter.read(cx).value(), recent).into_iter().cloned().collect()
    }

    fn attach(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.rows(cx).into_iter().nth(index) else { return };
        self.debugger.update(cx, |d, cx| d.attach_process(p, cx));
        window.close_dialog(cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let count = self.rows(cx).len();
        match event.keystroke.key.as_str() {
            "down" if count > 0 => self.selected = Some(self.selected.map_or(0, |s| (s + 1).min(count - 1))),
            "up" => self.selected = Some(self.selected.map_or(0, |s| s.saturating_sub(1))),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for AttachDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let rows = self.rows(cx);
        let recent = self.debugger.read(cx).attach_history().to_vec();
        let selected = self.selected.map(|s| s.min(rows.len().saturating_sub(1)));
        let list = rows.into_iter().enumerate().map(|(i, p)| {
            let again = recent.contains(&p.name);
            div()
                .id(("attach-row", i))
                .debug_selector(move || format!("attach-row-{i}"))
                .px_2()
                .py_0p5()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .rounded(px(4.))
                .cursor_pointer()
                .when(Some(i) == selected, |d| d.bg(theme.list_active))
                .hover(|d| d.bg(theme.list_hover))
                .child(div().w(px(56.)).flex_none().text_color(theme.muted_foreground).child(p.pid.to_string()))
                .child(div().flex_none().child(p.name.clone()))
                .child(
                    div()
                        .flex_none()
                        .px_1()
                        .rounded(px(3.))
                        .border_1()
                        .border_color(theme.border)
                        .text_color(theme.muted_foreground)
                        .text_xs()
                        .child(tag(p.kind)),
                )
                .when(again, |d| d.child(div().flex_none().text_color(theme.primary).text_xs().child("Recent")))
                .child(div().flex_1().min_w_0().truncate().text_color(theme.muted_foreground).child(p.command_line))
                .on_click(cx.listener(move |this, _, window, cx| this.attach(i, window, cx)))
        });
        let empty = self.loaded && self.rows(cx).is_empty();
        div()
            .id("attach-body")
            .flex()
            .flex_col()
            .gap_2()
            .capture_key_down(cx.listener(Self::on_key))
            .child(div().debug_selector(|| "attach-filter".into()).child(Input::new(&self.filter).small()))
            .children(self.error.clone().map(|e| div().text_color(theme.danger).child(e)))
            .when(!self.loaded, |d| {
                d.child(div().text_color(theme.muted_foreground).child("Listing processes\u{2026}"))
            })
            .when(empty, |d| {
                d.child(
                    div()
                        .debug_selector(|| "attach-empty".into())
                        .text_color(theme.muted_foreground)
                        .child("No process to attach to"),
                )
            })
            .child(div().id("attach-list").flex().flex_col().h(px(320.)).overflow_y_scroll().children(list))
    }
}

/// Opens Run › Attach to Process.
pub fn open(debugger: Entity<Debugger>, window: &mut Window, cx: &mut App) -> Entity<AttachDialog> {
    let backend = debugger.read(cx).backend().clone();
    let body = cx.new(|cx| AttachDialog::new(debugger, backend, window, cx));
    let shown = body.clone();
    window.open_dialog(cx, move |dialog, _, _| dialog.title("Attach to Process").w(px(640.)).child(shown.clone()));
    let filter = body.read(cx).filter.clone();
    window.defer(cx, move |window, cx| filter.update(cx, |f, cx| f.focus(window, cx)));
    body
}

#[cfg(test)]
mod tests {
    use super::{launch, reselect, visible};
    use ide_dap::attach::{AttachKind, AttachableProcess};
    use serde_json::json;
    use std::path::Path;

    fn process(pid: u32, name: &str, kind: AttachKind, port: Option<u16>) -> AttachableProcess {
        AttachableProcess {
            pid,
            name: name.into(),
            command_line: format!("/srv/{name} --serve"),
            kind,
            adapter: match kind {
                AttachKind::Go => "delve",
                AttachKind::Python => "debugpy",
                _ => "lldb-dap",
            }
            .into(),
            host: None,
            port,
        }
    }

    #[test]
    fn a_jvm_attach_carries_the_adapters_own_port() {
        let launch = launch(&process(7, "java", AttachKind::Java, Some(5005)), None);
        let extra: serde_json::Value = serde_json::from_str(
            super::with_debug_server(launch, 4711, Some("app".into())).extra_json.as_deref().unwrap(),
        )
        .unwrap();
        assert_eq!((extra["debugServer"].as_u64(), extra["port"].as_u64()), (Some(4711), Some(5005)));
        assert_eq!((extra["projectName"].as_str(), extra["timeout"].as_u64()), (Some("app"), Some(30_000)));
    }

    #[test]
    fn an_analyzer_attach_names_its_adapter_root_and_timeout() {
        let launch = launch(&process(7, "app", AttachKind::Java, Some(5005)), None);
        let launch = super::with_analyzer(launch, Path::new("/p"));
        let extra: serde_json::Value = serde_json::from_str(launch.extra_json.as_deref().unwrap()).unwrap();
        assert_eq!(launch.adapter, "java-analyzer");
        assert_eq!((extra["projectRoot"].as_str(), extra["timeout"].as_u64()), (Some("/p"), Some(30_000)));
    }

    #[test]
    fn selection_follows_its_process_across_a_refresh() {
        let rows = |pids: &[u32]| pids.iter().map(|p| process(*p, "app", AttachKind::Native, None)).collect::<Vec<_>>();
        assert_eq!(reselect(&rows(&[1, 2, 3]), Some(0), &rows(&[2, 3])), None);
        assert_eq!(reselect(&rows(&[1, 2, 3]), Some(2), &rows(&[2, 3])), Some(1));
        assert_eq!(reselect(&rows(&[1, 2, 3]), Some(1), &rows(&[1, 3])), None);
        assert_eq!(reselect(&rows(&[1, 2, 3]), None, &rows(&[1, 2, 3])), None);
        assert_eq!(reselect(&[], Some(0), &rows(&[1])), Some(0));
    }

    #[test]
    fn each_debugger_gets_its_attach_arguments() {
        let extra = |p: &AttachableProcess| -> serde_json::Value {
            serde_json::from_str(launch(p, None).extra_json.as_deref().unwrap()).unwrap()
        };
        let native = launch(&process(41, "app", AttachKind::Native, None), Some(Path::new("/work")));
        assert_eq!(
            (native.request.as_str(), native.adapter.as_str(), native.name.as_str()),
            ("attach", "lldb-dap", "app (41)")
        );
        assert_eq!(extra(&process(41, "app", AttachKind::Native, None)), json!({ "pid": 41 }));
        let unity = |adapter: &str| AttachableProcess {
            adapter: adapter.into(),
            ..process(45, "Unity Editor (Game)", AttachKind::Unity, None)
        };
        assert_eq!(extra(&unity("netcoredbg")), json!({ "processId": 45, "justMyCode": true }), "Unity 7");
        assert_eq!(extra(&unity("unity"))["name"], "Unity Editor (45)");
        assert_eq!(extra(&process(42, "srv", AttachKind::Go, None)), json!({ "mode": "local", "processId": 42 }));
        assert_eq!(extra(&process(43, "py", AttachKind::Python, Some(5678)))["debugServer"], 5678);
        assert_eq!(extra(&process(44, "node", AttachKind::Node, Some(9229)))["port"], 9229);
    }

    #[test]
    fn a_python_attach_keeps_the_host_debugpy_listens_on() {
        let server = |host: Option<&str>| {
            let p = AttachableProcess {
                host: host.map(str::to_owned),
                ..process(43, "py", AttachKind::Python, Some(5678))
            };
            let extra: serde_json::Value =
                serde_json::from_str(launch(&p, None).extra_json.as_deref().unwrap()).unwrap();
            extra["debugServer"].clone()
        };
        assert_eq!(server(None), json!(5678));
        assert_eq!(server(Some("192.168.1.20")), json!("192.168.1.20:5678"));
        assert_eq!(server(Some("fe80::1")), json!("[fe80::1]:5678"));
        assert_eq!(server(Some("[::1]")), json!("[::1]:5678"));
    }

    #[test]
    fn the_filter_and_the_recent_ones_first() {
        let all = [
            process(10, "server", AttachKind::Go, None),
            process(11, "app", AttachKind::Native, None),
            process(12, "app", AttachKind::Native, None),
            process(13, "worker", AttachKind::Native, None),
        ];
        let pids = |v: Vec<&AttachableProcess>| v.into_iter().map(|p| p.pid).collect::<Vec<_>>();
        assert_eq!(pids(visible(&all, "", &[])), [10, 11, 12, 13]);
        assert_eq!(pids(visible(&all, "APP", &[])), [11, 12]);
        assert_eq!(pids(visible(&all, "13", &[])), [13]);
        assert_eq!(pids(visible(&all, "--serve", &[])), [10, 11, 12, 13], "the command line");
        assert_eq!(pids(visible(&all, "", &["app".into()])), [12, 11, 10, 13], "recent first, the newest first");
    }
}
