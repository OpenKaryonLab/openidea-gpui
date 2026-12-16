//! Debug on a Go configuration with a run target (SSH host, Docker image or Compose service): the run starts the
//! program under Delve there (`ide_remote::delve`), the output announces the project folder and Delve's port, and the
//! debugger attaches as Go Remote does, with the local checkout mapped to that folder.
use crate::prompt::{Choice, Prompt};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use ide_core::remote_settings::{RunTarget, RunTargetKind};
use ide_remote::delve::{DELVE_MISSING, DELVE_MODULE, GO_DEBUG_FOLDER, INSTALL_PARAM};
use ide_remote::target::DEBUG_PARAM;
use ide_run::{OutputChunk, RunConfig};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// How long Delve has to listen once the target reports the project folder: it builds the program first, and a
/// `--rm` container has no build cache.
pub const READY_LIMIT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// What the run of a debug start tells the one that waits for it.
pub enum Event {
    /// The project folder on the target, from the line the host prints before Delve starts.
    Folder(String),
    /// Delve listens on this port.
    Port(u16),
    /// The target has no Delve and the run may not install it.
    Missing,
    /// The run ended; `None` when it never started.
    Ended(Option<crate::run::Exit>),
    /// Stop was pressed in Debug while waiting.
    Cancelled,
    Timeout,
}

/// Reads the announcements out of the run's output, a line at a time, and carries what the run starts: the debug
/// run, which only the launch has (never the tab or a rerun), and whether the start was given up before it began.
pub struct Watch {
    events: UnboundedSender<Event>,
    lines: [String; 3],
    launch: RunConfig,
    cancelled: Arc<AtomicBool>,
}

impl Watch {
    pub fn new(events: UnboundedSender<Event>, launch: RunConfig, cancelled: Arc<AtomicBool>) -> Self {
        Self { events, lines: Default::default(), launch, cancelled }
    }

    pub fn events(&self) -> UnboundedSender<Event> {
        self.events.clone()
    }

    pub fn launch(&self) -> &RunConfig {
        &self.launch
    }

    /// Stop, Cancel or the end of the start came before the run began: it must not begin.
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn push(&mut self, chunk: &OutputChunk) {
        let (i, text) = match chunk {
            OutputChunk::Stdout { text } => (0, text),
            OutputChunk::Stderr { text } => (1, text),
            OutputChunk::System { text } => (2, text),
        };
        let buffer = &mut self.lines[i];
        buffer.push_str(text);
        while let Some(end) = buffer.find('\n') {
            let line: String = buffer.drain(..=end).collect();
            if let Some(event) = announced(line.trim_end_matches(['\r', '\n'])) {
                self.events.unbounded_send(event).ok();
            }
        }
        // No line we wait for is this long.
        if buffer.len() > 4096 {
            buffer.clear();
        }
    }
}

fn announced(line: &str) -> Option<Event> {
    if line == DELVE_MISSING {
        return Some(Event::Missing);
    }
    if let Some(folder) = line.strip_prefix(GO_DEBUG_FOLDER) {
        return Some(Event::Folder(folder.to_owned()));
    }
    // `API server listening at: [::]:40000`
    let (_, address) = line.split_once("API server listening at: ")?;
    address.rsplit(':').next()?.trim().parse().ok().map(Event::Port)
}

/// The window's answers to the first-run question, per configuration and target, and the start under way.
#[derive(Default)]
pub struct State {
    approved: HashSet<(String, String)>,
    waiting: Option<(UnboundedSender<Event>, Arc<AtomicBool>)>,
}

impl State {
    pub fn approved(&self, config: &RunConfig, target: &RunTarget) -> bool {
        self.approved.contains(&(config.id.clone(), target.id.clone()))
    }

    pub fn approve(&mut self, config: &RunConfig, target: &RunTarget) {
        self.approved.insert((config.id.clone(), target.id.clone()));
    }

    /// A start begins: what it listens to, what it tells the run, and the state Stop and the end share.
    pub fn begin(&mut self) -> (UnboundedSender<Event>, UnboundedReceiver<Event>, Arc<AtomicBool>) {
        let (events, announced) = unbounded();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.waiting = Some((events.clone(), cancelled.clone()));
        (events, announced, cancelled)
    }

    /// A start is under way: Stop in Debug can end it.
    pub fn is_waiting(&self) -> bool {
        self.waiting.is_some()
    }

    /// Stop in Debug: the start under way ends, and the run it has not begun yet never does.
    pub fn cancel(&mut self) {
        if let Some((events, cancelled)) = &self.waiting {
            cancelled.store(true, Ordering::Release);
            events.unbounded_send(Event::Cancelled).ok();
        }
    }

    /// The start is over; whether Stop came before. A run that has not begun by now never does.
    pub fn finish(&mut self) -> bool {
        self.waiting.take().is_some_and(|(_, cancelled)| cancelled.swap(true, Ordering::AcqRel))
    }
}

/// The run target id when Debug on `config` starts its program under Delve there. Go Remote and Go Core Dump
/// open a Delve that the run does not start.
pub fn target_of(config: &RunConfig) -> Option<&str> {
    let id = config.extras.target.as_deref().filter(|t| !t.is_empty() && !t.starts_with("plugin-target:"))?;
    let own = !matches!(config.extras.params.get("goKind").map(String::as_str), Some("remote" | "core"));
    (config.kind == "go" && ide_remote::delve::go_debug(config) && own).then_some(id)
}

/// The run that starts `config` under Delve on its target, or why that cannot be done. The debug parameters are
/// only in this one: the Run tab, a saved configuration and a rerun there never have them.
pub fn run_config(config: &RunConfig, root: &str, install: bool) -> Result<RunConfig, String> {
    if config.extras.params.get("workDir").is_some_and(|d| !d.trim().is_empty()) {
        return Err(format!(
            "\"{}\" has a working directory, which Delve on a run target does not use: clear it and choose the module.",
            config.name
        ));
    }
    let mut run = match config.extras.params.contains_key("goKind") {
        true => crate::launch::go_form_plain(config, root),
        false => config.clone(),
    };
    if !config.extras.params.contains_key("goKind") {
        // The form wrote its own `--` before the program's arguments; a typed command gets one.
        ide_remote::delve::mark_program(&run.command, &mut run.args);
    }
    ide_remote::delve::delve_command(&run.command, &run.args, "127.0.0.1", 0, false).map_err(|e| e.message)?;
    // The before launch steps ran before Debug started.
    run.extras.before_launch.clear();
    run.extras.params.insert(DEBUG_PARAM.into(), "true".into());
    if install {
        run.extras.params.insert(INSTALL_PARAM.into(), "true".into());
    }
    Ok(run)
}

/// Attaches to Delve on the forwarded `port`, the local `root` mapped to the project `folder` on the target.
pub fn attach(config: &RunConfig, root: PathBuf, folder: &str, port: u16) -> ide_dap::LaunchConfig {
    let extra = json!({
        "mode": "remote",
        "debugServer": format!("127.0.0.1:{port}"),
        "substitutePath": [{ "from": root.to_string_lossy(), "to": folder }],
    });
    ide_dap::LaunchConfig {
        name: config.name.clone(),
        adapter: "delve".into(),
        request: "attach".into(),
        program: None,
        args: vec![],
        cwd: Some(root.into()),
        env: BTreeMap::new(),
        extra_json: Some(extra.to_string()),
    }
}

fn describe(target: &RunTarget) -> String {
    match target.kind {
        RunTargetKind::Docker => format!("{} (image {})", target.name, target.image),
        RunTargetKind::Compose => format!("{} (Compose service {})", target.name, target.service),
        _ => format!("{} (SSH host)", target.name),
    }
}

/// What the first debug run of `config` on `target` asks the user to allow; `debug` is the answer that goes on.
pub fn first_run(config: &RunConfig, run: &RunConfig, target: &RunTarget, debug: Choice) -> Prompt {
    // A typed command is shown as written, without the separator the run adds; a form's is what it turns into.
    let shown = if config.extras.params.contains_key("goKind") { run } else { config };
    let go = std::path::Path::new(&shown.command).file_stem().is_some_and(|n| n == "go");
    let command: Vec<&str> =
        std::iter::once(shown.command.as_str()).chain(shown.args.iter().map(String::as_str)).collect();
    Prompt {
        title: format!("Debug on {}", target.name),
        body: format!(
            "\"{}\" runs on {}.\nIt needs {} there.\nCommand: {}\nThe debugger port is open on this computer's loopback only.",
            config.name,
            describe(target),
            if go { "Go and Delve (dlv)" } else { "Delve (dlv)" },
            command.join(" "),
        ),
        input: None,
        choices: vec![debug.primary(), Choice::cancel()],
    }
}

/// The question when the target has no Delve; `install` is the answer that goes on.
pub fn install_delve(target: &RunTarget, install: Choice) -> Prompt {
    let lasting = if matches!(target.kind, RunTargetKind::Docker | RunTargetKind::Compose) {
        "\nThe container is removed after the run, so Delve lasts for this run only: add dlv to the image to keep it."
    } else {
        ""
    };
    Prompt {
        title: format!("Delve is not installed on {}", target.name),
        body: format!(
            "Debugging needs Delve there. Install it with:\ngo install {DELVE_MODULE}\nIt goes to the GOBIN or GOPATH bin folder of the target.{lasting}"
        ),
        input: None,
        choices: vec![install.primary(), Choice::cancel()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn go(args: &[&str]) -> RunConfig {
        RunConfig {
            id: "c".into(),
            name: "c".into(),
            kind: "go".into(),
            command: "go".into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: Some("delve".into()),
            allow_parallel: false,
            extras: Default::default(),
        }
    }

    fn drain(rx: &mut UnboundedReceiver<Event>) -> Vec<String> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(|e| match e {
                Event::Folder(f) => format!("folder {f}"),
                Event::Port(p) => format!("port {p}"),
                Event::Missing => "missing".into(),
                _ => "other".into(),
            })
            .collect()
    }

    #[test]
    fn the_output_announces_the_folder_the_port_and_a_missing_delve() {
        let (tx, mut rx) = unbounded();
        let mut w = Watch::new(tx, go(&[]), Default::default());
        let out = |text: &str| OutputChunk::Stdout { text: text.into() };
        w.push(&OutputChunk::System { text: format!("{GO_DEBUG_FOLDER}/work spaces/app\n") });
        w.push(&out("API server listening at: [::]:"));
        assert_eq!(drain(&mut rx), ["folder /work spaces/app"]);
        w.push(&out("40123\r\nnoise\n"));
        assert_eq!(drain(&mut rx), ["port 40123"]);
        w.push(&out(&format!("{DELVE_MISSING}\n")));
        w.push(&out(&format!("not {DELVE_MISSING}\n")));
        assert_eq!(drain(&mut rx), ["missing"]);
    }

    #[test]
    fn only_a_go_debug_with_its_own_delve_uses_the_target_flow() {
        let mut c = go(&["run", "."]);
        assert_eq!(target_of(&c), None);
        c.extras.target = Some("t".into());
        assert_eq!(target_of(&c), Some("t"));
        c.extras.params.insert("goKind".into(), "remote".into());
        assert_eq!(target_of(&c), None);
        c.extras.params.insert("goKind".into(), "run".into());
        assert_eq!(target_of(&c), Some("t"));
        c.extras.target = Some("plugin-target:x".into());
        assert_eq!(target_of(&c), None);
    }

    #[test]
    fn the_run_carries_the_debug_parameters_and_refuses_what_delve_cannot_express() {
        assert!(run_config(&go(&["run", "-exec", "x", "."]), "/p", false).unwrap_err().contains("-exec"));
        let mut c = go(&["run", "."]);
        let param = |run: &RunConfig, key: &str| run.extras.params.get(key).cloned();
        let run = run_config(&c, "/p", false).unwrap();
        assert_eq!((param(&run, DEBUG_PARAM).as_deref(), param(&run, INSTALL_PARAM)), (Some("true"), None));
        assert_eq!(param(&run_config(&c, "/p", true).unwrap(), INSTALL_PARAM).as_deref(), Some("true"));
        c.extras.params.insert("workDir".into(), "data".into());
        assert!(run_config(&c, "/p", false).unwrap_err().contains("working directory"));
    }

    #[test]
    fn the_separator_before_the_program_arguments_stays_for_the_build_flags_merge() {
        let mut c = go(&["build", "-tags=dbg", "."]);
        c.extras.params =
            [("goKind", "build"), ("scope", "package"), ("target", "."), ("programArgv", r#"["-tags","prod","x.go"]"#)]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect();
        let run = run_config(&c, "/p", false).unwrap();
        assert_eq!(run.args, ["run", "-tags=dbg", ".", "--", "-tags", "prod", "x.go"]);
        let typed = |args: &[&str]| run_config(&go(args), "/p", false).unwrap().args;
        assert_eq!(typed(&["run", ".", "-tags", "prod"]), ["run", ".", "--", "-tags", "prod"]);
        assert_eq!(typed(&["run", ".", "--", "-x"]), ["run", ".", "--", "--", "-x"], "a typed `--` survives");
    }

    #[test]
    fn the_before_launch_steps_do_not_run_a_second_time() {
        let mut c = go(&["run", "."]);
        c.extras.before_launch = vec![ide_run::BeforeLaunchTask { kind: "command".into(), ..Default::default() }];
        assert!(run_config(&c, "/p", false).unwrap().extras.before_launch.is_empty());
        assert_eq!(c.extras.before_launch.len(), 1, "the configuration of the tab keeps them");
    }

    #[test]
    fn stop_and_the_end_of_the_start_share_one_state() {
        let mut state = State::default();
        assert!(!state.is_waiting() && !state.finish());
        let (events, mut announced, cancelled) = state.begin();
        assert!(state.is_waiting());
        let watch = Watch::new(events, go(&[]), cancelled);
        assert!(!watch.cancelled());
        state.cancel();
        assert!(watch.cancelled(), "the run that has not begun sees Stop");
        assert!(matches!(announced.try_recv(), Ok(Event::Cancelled)));
        assert!(state.finish() && !state.is_waiting());

        let (_events, _announced, cancelled) = state.begin();
        assert!(!state.finish(), "no Stop came");
        assert!(cancelled.load(Ordering::Acquire), "a run that has not begun by the end never does");
    }

    #[test]
    fn the_attach_maps_the_local_root_to_the_project_folder() {
        let l = attach(&go(&[]), PathBuf::from("/my proj"), "/workspaces/my proj", 41000);
        let extra: serde_json::Value = serde_json::from_str(l.extra_json.as_deref().unwrap()).unwrap();
        assert_eq!(
            extra,
            json!({
                "mode": "remote",
                "debugServer": "127.0.0.1:41000",
                "substitutePath": [{ "from": "/my proj", "to": "/workspaces/my proj" }],
            })
        );
        assert_eq!((l.adapter.as_str(), l.request.as_str()), ("delve", "attach"));
    }
}
