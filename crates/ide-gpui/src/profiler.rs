//! Run with Profiler: runs a configuration under the sampling profiler of its runtime (async-profiler for JVM programs
//! and Gradle `run` / test tasks, Java Flight Recorder without it, `node --cpu-prof`, cProfile, py-spy, yappi or
//! memray, dotnet-trace, perf) and opens what it recorded in a Profiler tab: a flame graph, the call tree and the
//! method list. Saved snapshots (`.cpuprofile`, `pstats`, `.jfr`) open there too.

use crate::jvmagent;
use crate::lsp::Intel;
use crate::prompt::Level;
use crate::theme;
use crate::workspace::{ToolId, Workspace};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeError, IdeResult, IpcPath, Pos};
use ide_host::Host;
use ide_profiler::{Profile, ProfileFrameKind, ProfileMode, ProfilePrepared, ProfileSpec};
use ide_run::RunConfig;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

actions!(profiler, [RunWithProfiler, ProfileAllocations, OpenProfilerSnapshot]);

/// Profiles kept per project.
const KEEP_RUNS: usize = 10;
const GRADLE_SCRIPT: &str = "openidea-profile.gradle";
/// Height of a flame graph row.
const ROW: f32 = 20.;
/// Frames narrower than this share of the shown root are left out of the flame graph.
const MIN_SHARE: f64 = 0.002;

fn program(command: &str) -> String {
    let name = command.rsplit(['/', '\\']).next().unwrap_or(command);
    let name = name.strip_suffix(".exe").or_else(|| name.strip_suffix(".cmd")).unwrap_or(name);
    name.to_owned()
}

/// Whether Profile is offered for `config`; the host's plan may still name a missing profiler.
pub fn supports(config: &RunConfig) -> bool {
    if jvmagent::is_gradle(config) {
        return config.is_test || config.args.iter().any(|a| jvmagent::is_gradle_jvm_task(a));
    }
    if config.kind == "dotnet" {
        // dotnet-trace runs on this machine only.
        return config.extras.target.as_ref().is_none_or(|t| t.is_empty());
    }
    let p = program(&config.command);
    let manager_run = matches!(p.as_str(), "uv" | "poetry" | "pdm" | "pipenv" | "hatch" | "rye")
        && config.args.first().is_some_and(|a| a == "run");
    matches!(p.as_str(), "java" | "node" | "npx" | "tsx" | "ts-node" | "npm" | "pnpm" | "yarn" | "cargo")
        || p.starts_with("python")
        || matches!(p.as_str(), "py" | "pytest" | "py.test")
        || manager_run
        || matches!(config.kind.as_str(), "native" | "python" | "pytest" | "unittest")
}

/// Whether the runtime of `config` can record allocations: JVMs, and Python with memray except on Windows.
pub fn supports_allocations(config: &RunConfig) -> bool {
    jvmagent::is_gradle(config) && supports(config)
        || program(&config.command) == "java"
        || !cfg!(windows) && config.kind != "native" && ide_run::wrap::python_command(config).is_some()
}

/// The folder a run writes its Java Flight Recorder recordings into: `java` with the recording option, or a Gradle
/// build with the profiler's init script.
pub fn recording_dir(config: &RunConfig) -> Option<PathBuf> {
    let java = config.args.iter().find(|a| a.starts_with("-XX:StartFlightRecording="));
    if let Some(file) = java.and_then(|a| a.rsplit_once("filename=")) {
        return Path::new(file.1).parent().map(Path::to_path_buf);
    }
    let script = config.args.iter().map(Path::new).find(|a| a.ends_with("jfr.init.gradle"))?;
    script.parent().map(Path::to_path_buf)
}

/// Asks the JVMs that record into `dir` to write their recordings now. Every process is looked at, not only the run's:
/// a Gradle daemon forks the JVMs of its tasks.
pub(crate) fn dump_recordings(dir: &Path) {
    let done = ide_dap::attach::list_processes().map_err(|e| e.message).and_then(|all| {
        let all: Vec<_> = all
            .into_iter()
            .map(|p| ide_profiler::RunProcess { pid: p.pid, exe: p.exe.into(), command_line: p.args })
            .collect();
        ide_profiler::dump_jfr_before_stop(&all, dir)
    });
    if let Err(e) = done {
        tracing::info!("the flight recording was not written before Stop: {e}");
    }
}

/// The JVM options a plan for `java` added to `JAVA_TOOL_OPTIONS`, split as the JVM splits them.
pub fn added_jvm_options(before: Option<&str>, after: &str) -> Vec<String> {
    let added = match before.map(str::trim).filter(|b| !b.is_empty()) {
        Some(b) => after.trim().strip_prefix(b).unwrap_or(after),
        None => after,
    };
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    for c in added.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
            }
            c => word.push(c),
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

/// A Gradle init script that starts the `run` / `bootRun` JVM and the test workers with `options`.
pub fn gradle_script(options: &[String]) -> String {
    let list = options
        .iter()
        .map(|o| format!("'{}'", o.replace('\\', "\\\\").replace('\'', "\\'")))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "// Profile launch of a Gradle build: the run / bootRun JVM and the test workers start with the profiler.
def options = [{list}]
def each = {{ tasks, Closure action -> tasks.configureEach(action) }}
gradle.projectsEvaluated {{
    allprojects {{
        each(tasks.withType(Test)) {{ Test task ->
            task.outputs.upToDateWhen {{ false }}
            task.doFirst {{ task.jvmArgs(options) }}
        }}
        each(tasks.matching {{ it.name == 'run' || it.name == 'bootRun' }}) {{ task ->
            if (task instanceof JavaExec) task.doFirst {{ task.jvmArgs(options) }}
        }}
    }}
}}
"
    )
}

/// The plan for a Gradle configuration: the JVM plan's agent goes into the JVMs the build starts, not into Gradle's.
fn gradle_plan(root: &Path, config: &RunConfig, out: &Path, mode: ProfileMode) -> IdeResult<ProfilePrepared> {
    if !supports(config) {
        return Ok(ProfilePrepared::Unsupported {
            reason: "Profile runs the application or the tests of a Gradle build: its tasks need run, bootRun or test."
                .into(),
        });
    }
    let mut java = RunConfig { kind: "application".into(), command: "java".into(), args: Vec::new(), ..config.clone() };
    // The options the JVMs have anyway, the IDE's own when the configuration sets none: only what the profiler adds
    // goes into `jvmArgs`, so an inherited agent is not loaded twice.
    let before = java.env.remove("JAVA_TOOL_OPTIONS").or_else(|| std::env::var("JAVA_TOOL_OPTIONS").ok());
    let plan = ide_profiler::prepare(root, &java, out, mode, "");
    let ProfilePrepared::Ready { profiler, launch, spec } = plan else { return Ok(plan) };
    if matches!(spec, ProfileSpec::Jfr { .. }) {
        let runs = |a: &String| matches!(a.rsplit(':').next(), Some("run" | "bootRun"));
        if config.args.iter().any(runs) {
            return Ok(ide_profiler::prepare(root, config, out, mode, ""));
        }
        return Ok(ProfilePrepared::MissingTool {
            tool: "async-profiler".into(),
            message: "Profiling the tests of a Gradle build needs async-profiler: unpack a release and put its \
                      bin/asprof on the PATH (or set ASYNC_PROFILER_HOME)."
                .into(),
            install: None,
            homepage: Some("https://github.com/async-profiler/async-profiler".into()),
        });
    }
    let after = launch.env.get("JAVA_TOOL_OPTIONS").cloned().unwrap_or_default();
    let options = added_jvm_options(before.as_deref(), &after);
    let script = out.join(GRADLE_SCRIPT);
    std::fs::write(&script, gradle_script(&options))?;
    let mut launch = config.clone();
    launch.args = ["--init-script".to_owned(), script.to_string_lossy().into_owned()]
        .into_iter()
        .chain(config.args.iter().cloned())
        .collect();
    Ok(ProfilePrepared::Ready { profiler, launch: Box::new(launch), spec })
}

/// How to run `config` under a profiler, or which profiler is missing.
pub async fn prepare(
    host: &Arc<Host>,
    window: &str,
    config: RunConfig,
    mode: ProfileMode,
) -> IdeResult<ProfilePrepared> {
    host.require_trust(window)?;
    let project = host.project(window)?;
    let (root, cache) = (project.root.clone(), project.cache_dir.join("profiles"));
    let python = project.settings.effective().languages.python.profiler.clone();
    let config = if config.kind == "dotnet" && mode == ProfileMode::Cpu {
        dotnet_config(host, root.clone(), config).await?
    } else {
        config
    };
    host.blocking(move || {
        let out = ide_run::wrap::new_output_dir(&cache, KEEP_RUNS)?;
        if jvmagent::is_gradle(&config) {
            return gradle_plan(&root, &config, &out, mode);
        }
        Ok(ide_profiler::prepare(&root, &config, &out, mode, &python))
    })
    .await
}

const DOTNET_TRACE: &str = "dotnet-trace";

/// A .NET Project configuration with its launch profile applied and, in its fields, the built program (`targetPath`)
/// and `dotnetTrace`: the dotnet-trace the IDE installed or the one on `PATH`.
async fn dotnet_config(host: &Arc<Host>, root: PathBuf, config: RunConfig) -> IdeResult<RunConfig> {
    if config.extras.target.as_ref().is_some_and(|t| !t.is_empty()) {
        return Err(IdeError::invalid("Profiling a .NET project runs on this machine only, not on a run target."));
    }
    let data = host.local_data_dir.clone();
    let find = move || {
        let info = ide_tools::Tools::new(&data).info(DOTNET_TRACE, &[])?;
        let path = info.path.ok_or_else(|| IdeError::missing_tool(DOTNET_TRACE))?;
        // An older one on PATH rejects the profiles the run asks for.
        if let Some(version) = info.version.filter(|v| !ide_profiler::dotnet_trace_supported(v)) {
            return Err(IdeError::unavailable(format!(
                "dotnet-trace {version} is older than {}, the first version Profile works with. Update it \
                 with `dotnet tool update --global dotnet-trace`.",
                ide_profiler::DOTNET_TRACE_MIN
            )));
        }
        Ok(path)
    };
    let trace = host.blocking(find).await?;
    let resolve_root = root.clone();
    let mut config = host.blocking(move || ide_run::dotnet::resolve(&resolve_root, config)).await?;
    let target = ide_run::dotnet::target_path(&root, &config).await?;
    config.extras.params.insert("targetPath".into(), target);
    config.extras.params.insert("dotnetTrace".into(), trace.to_string_lossy().into_owned());
    config.extras.before_launch.clear();
    Ok(config)
}

/// Run with Profiler on `config`: the plan runs in the Run tool window; once it ends, its profile opens in a tab.
pub fn run(ws: &mut Workspace, config: RunConfig, mode: ProfileMode, cx: &mut Context<Workspace>) {
    // The trace starts the built program itself, so the build comes first.
    if config.kind == "dotnet" && mode == ProfileMode::Cpu && supports(&config) {
        let (run, weak, steps) = (ws.run_bar().read(cx).run().clone(), cx.entity().downgrade(), config.clone());
        cx.defer(move |cx| {
            let then = move |_: &mut crate::run::Run, _: RunConfig, cx: &mut Context<crate::run::Run>| {
                let start = move |cx: &mut App| drop(weak.update(cx, |w, cx| start(w, config, mode, cx)));
                cx.defer(start);
            };
            run.update(cx, |r, cx| r.after_steps(steps, then, cx))
        });
        return;
    }
    start(ws, config, mode, cx)
}

fn start(ws: &mut Workspace, config: RunConfig, mode: ProfileMode, cx: &mut Context<Workspace>) {
    let backend = ws.backend().clone();
    let plan_config = config.clone();
    let plan = backend.call_trusted(cx, move |host, w| async move { prepare(&host, &w, plan_config, mode).await });
    cx.spawn(async move |ws, cx| {
        let plan = plan.await;
        ws.update(cx, |w, cx| match plan {
            Err(e) if matches!(&e.data, Some(ide_core::error::ErrorData::Tool { missing: true, .. })) => {
                let text = "Profiling needs the .NET tool dotnet-trace.";
                let text = crate::locale::text(text).to_string();
                w.tool_prompts()
                    .clone()
                    .update(cx, |t, cx| t.offer_tool(DOTNET_TRACE.to_owned(), Level::Warning, text, cx));
            }
            Err(e) => w.notify(Level::Error, format!("Cannot profile '{}': {}", config.name, e.message), cx),
            Ok(ProfilePrepared::Unsupported { reason }) => {
                w.notify(Level::Info, format!("Cannot profile '{}'. {reason}", config.name), cx)
            }
            Ok(ProfilePrepared::MissingTool { tool, message, install, homepage }) => {
                offer_install(w, &tool, &message, install, homepage, (config.clone(), mode), cx)
            }
            Ok(ProfilePrepared::Ready { launch, spec, .. }) => {
                let weak = cx.entity().downgrade();
                let name = config.name.clone();
                w.show_tool(ToolId::Run, cx);
                let run = w.run_bar().read(cx).run().clone();
                cx.defer(move |cx| {
                    run.update(cx, |r, cx| {
                        r.start_then(
                            *launch,
                            move |_, exit, cx| {
                                // Stop ends a profiled program too: what it recorded until then is the profile.
                                if exit.is_some() {
                                    let again = Some((config.clone(), mode));
                                    weak.update(cx, |w, cx| collect_then(w, name, spec, again, cx)).ok();
                                }
                            },
                            cx,
                        )
                    })
                });
            }
        })
        .ok();
    })
    .detach();
}

/// The balloon for a missing profiler: Install runs the install command in the Run tool window, then profiles
/// `config` again.
fn offer_install(
    w: &mut Workspace,
    tool: &str,
    message: &str,
    install: Option<ide_profiler::ProfilerInstall>,
    homepage: Option<String>,
    (config, mode): (RunConfig, ProfileMode),
    cx: &mut Context<Workspace>,
) {
    let install = install.map(|i| crate::toolprompt::install_config(tool, i.command, i.args, i.cwd));
    let again = Rc::new(move |w: &mut Workspace, cx: &mut Context<Workspace>| run(w, config.clone(), mode, cx));
    crate::toolprompt::offer_install_then(
        w,
        format!("{tool} is not installed. {message}"),
        install,
        homepage,
        again,
        cx,
    );
}

/// Reads the profile `spec` names into a Profiler tab titled after `name`.
pub fn collect(w: &mut Workspace, name: String, spec: ProfileSpec, cx: &mut Context<Workspace>) {
    collect_then(w, name, spec, None, cx)
}

/// The Cargo profile a `cargo run` configuration builds with (`dev`, `release`, `--profile NAME`).
pub fn cargo_profile(config: &RunConfig) -> Option<String> {
    if program(&config.command) != "cargo" {
        return None;
    }
    let mut args = config.args.iter().skip_while(|a| a.starts_with('+'));
    let mut profile = "dev".to_owned();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--" => break,
            "-r" | "--release" => profile = "release".into(),
            "--profile" => profile = args.next()?.clone(),
            _ => {
                if let Some(p) = a.strip_prefix("--profile=") {
                    profile = p.to_owned();
                }
            }
        }
    }
    Some(profile)
}

/// The environment that builds the program of a `cargo run` configuration with line tables (file and line of every
/// frame, inlined functions included) without editing Cargo.toml: `CARGO_PROFILE_RELEASE_DEBUG=line-tables-only`.
pub fn debug_info_env(config: &RunConfig) -> Option<(String, String)> {
    let profile = cargo_profile(config)?;
    let name = profile.to_ascii_uppercase().replace('-', "_");
    Some((format!("CARGO_PROFILE_{name}_DEBUG"), "line-tables-only".into()))
}

/// The note for a profile whose program binaries carry no debug info: their frames have no source.
pub fn debug_info_note(profile: &Profile, config: Option<&RunConfig>) -> Option<String> {
    let names: Vec<String> = profile
        .without_debug_info
        .iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    if names.is_empty() {
        return None;
    }
    let list = names.join(", ");
    let (was, its, it) = if names.len() > 1 { ("were", "their", "them") } else { ("was", "its", "it") };
    Some(match config.and_then(cargo_profile) {
        Some(p) => format!(
            "{list} {was} built without debug info (the {p} profile), so {its} frames have no source. \
             Profile again with line tables, or set `debug = \"line-tables-only\"` in [profile.{p}]."
        ),
        None => format!("{list} {was} built without debug info, so {its} frames have no source. Rebuild {it} with -g."),
    })
}

/// [`collect`]; with `again`, the configuration that recorded it, a profile without debug info offers to profile that
/// configuration again with line tables.
fn collect_then(
    w: &mut Workspace,
    name: String,
    spec: ProfileSpec,
    again: Option<(RunConfig, ProfileMode)>,
    cx: &mut Context<Workspace>,
) {
    let of = spec.clone();
    let task = w
        .backend()
        .call_trusted(cx, move |host, _| async move { host.blocking(move || ide_profiler::collect(&spec)).await });
    cx.spawn(async move |ws, cx| {
        let result = task.await;
        ws.update(cx, |w, cx| match result {
            Ok(profile) => {
                let note = debug_info_note(&profile, again.as_ref().map(|(c, _)| c));
                open(w, name, profile, Some(of), cx);
                if let Some(note) = note {
                    offer_debug_info(w, note, again, cx);
                }
            }
            Err(e) => w.notify(Level::Warning, format!("Profile of '{name}': {}", e.message), cx),
        })
        .ok();
    })
    .detach();
}

fn offer_debug_info(
    w: &mut Workspace,
    note: String,
    again: Option<(RunConfig, ProfileMode)>,
    cx: &mut Context<Workspace>,
) {
    let rerun = again.and_then(|(config, mode)| {
        let (key, value) = debug_info_env(&config)?;
        let mut config = config;
        config.env.insert(key, value);
        Some((config, mode))
    });
    let Some((config, mode)) = rerun else {
        return w.notify(Level::Info, note, cx);
    };
    let weak = cx.entity().downgrade();
    let action: crate::toolprompt::Handler = Rc::new(move |_, cx| {
        let config = config.clone();
        weak.update(cx, |w, cx| run(w, config, mode, cx)).ok();
    });
    w.overlay().update(cx, |o, cx| o.offer(Level::Info, note, vec![("Profile with Debug Info", action)], cx));
}

/// Run with Profiler on the selected configuration.
pub fn run_selected(ws: &mut Workspace, mode: ProfileMode, cx: &mut Context<Workspace>) {
    let selected = ws.run_bar().read(cx).run().read(cx).selected_config().cloned();
    match selected {
        Some(config) => run(ws, config, mode, cx),
        None => ws.notify(Level::Info, "No run configuration selected.", cx),
    }
}

/// File › Open Profiler Snapshot: a `.cpuprofile`, `pstats` or `.jfr` file.
pub fn pick_snapshot(_ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Open".into()),
    });
    cx.spawn_in(window, async move |ws, cx| {
        if let Ok(Ok(Some(paths))) = chosen.await
            && let Some(path) = paths.into_iter().next()
        {
            ws.update(cx, |w, cx| open_snapshot(w, path, cx)).ok();
        }
    })
    .detach();
}

pub fn open_snapshot(w: &mut Workspace, path: PathBuf, cx: &mut Context<Workspace>) {
    let root = w.project().map(|p| IpcPath::from(p.root.clone()));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let spec = |mode| ProfileSpec::SnapshotFile { path: path.clone().into(), root: root.clone(), mode };
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("jfr")) {
        return collect(w, name, spec(None), cx);
    }
    // A recording's CPU and allocation samples open as two tabs, CPU in front.
    let (first, allocations) = (spec(None), spec(Some(ProfileMode::Allocations)));
    let task = w.backend().call_trusted(cx, move |host, _| async move {
        host.blocking(move || {
            let profile = ide_profiler::collect(&first)?;
            let more = (profile.mode == ProfileMode::Cpu).then(|| ide_profiler::collect(&allocations).ok()).flatten();
            Ok((profile, more))
        })
        .await
    });
    cx.spawn(async move |ws, cx| {
        let result = task.await;
        ws.update(cx, |w, cx| match result {
            Ok((profile, more)) => {
                if let Some(more) = more {
                    open(w, format!("{name} Allocations"), more, None, cx);
                }
                open(w, name, profile, None, cx);
            }
            Err(e) => w.notify(Level::Warning, format!("Profile of '{name}': {}", e.message), cx),
        })
        .ok();
    })
    .detach();
}

/// Opens `profile` in a tab. `spec` is where it was read, to read a single thread of it again.
fn open(w: &mut Workspace, name: String, profile: Profile, spec: Option<ProfileSpec>, cx: &mut Context<Workspace>) {
    let intel = w.intel().clone();
    let root = w.project().map(|p| p.root.clone());
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let ws = cx.entity().downgrade();
    let view = cx.new(|cx| {
        let mut view = ProfilerView::new(profile, intel, root, cx);
        view.source = spec.filter(|s| matches!(s, ProfileSpec::PythonRun { .. })).map(|s| (ws, s));
        view
    });
    let tab = crate::editor::ViewTab {
        key: format!("profile:{serial}"),
        title: format!("{name} Profile").into(),
        icon: "profile",
        view: view.into(),
    };
    w.editors().update(cx, |a, cx| a.open_view(tab, cx));
}

// --- the model of the tab ------------------------------------------------------------------------

/// `812 ms`, `1,204 samples`, `3.1 MB`.
pub fn weight(w: f64, unit: &str) -> String {
    match unit {
        "bytes" => crate::debug::size(w as u64),
        "ms" if w >= 10_000. => format!("{:.1} s", w / 1000.),
        "ms" => format!("{} ms", w.round() as u64),
        _ => format!("{} {unit}", w.round() as u64),
    }
}

/// `12.5%`.
pub fn share(w: f64, total: f64) -> String {
    if total <= 0. {
        return "0%".into();
    }
    let p = w / total * 100.;
    if p >= 10. || p == 0. { format!("{p:.0}%") } else { format!("{p:.1}%") }
}

/// A box of the flame graph: `node` at `depth` below the shown root, spanning `x0..x1` of the width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlameBox {
    pub node: u32,
    pub depth: usize,
    pub x0: f64,
    pub x1: f64,
}

/// The flame graph of the subtree at `zoom`, widest first per level; boxes under [`MIN_SHARE`] are left out.
pub fn flame(profile: &Profile, zoom: u32) -> Vec<FlameBox> {
    let Some(top) = profile.nodes.get(zoom as usize) else { return Vec::new() };
    let total = top.total.max(f64::MIN_POSITIVE);
    let mut out = vec![FlameBox { node: zoom, depth: 0, x0: 0., x1: 1. }];
    let mut at = 0;
    while at < out.len() {
        let FlameBox { node, depth, x0, .. } = out[at];
        at += 1;
        let mut x = x0;
        for &child in &profile.nodes[node as usize].children {
            let w = profile.nodes[child as usize].total / total;
            if w >= MIN_SHARE {
                out.push(FlameBox { node: child, depth: depth + 1, x0: x, x1: x + w });
            }
            x += w;
        }
    }
    out
}

/// The nodes on the way from the root down the heaviest child while it holds most of its parent: opened at first.
pub fn hot_path(profile: &Profile) -> HashSet<u32> {
    hot_path_from(profile, 0)
}

fn hot_path_from(profile: &Profile, start: u32) -> HashSet<u32> {
    let mut open = HashSet::from([start]);
    let mut at = start;
    while let Some(&child) = profile.nodes.get(at as usize).and_then(|n| n.children.first()) {
        let (parent, heavy) = (&profile.nodes[at as usize], &profile.nodes[child as usize]);
        if heavy.total < parent.total * 0.5 {
            break;
        }
        open.insert(child);
        at = child;
    }
    open
}

/// The call tree as shown: `(node, depth)` of every row under the open nodes, the root left out. A `focused` node is
/// the only one at the top.
pub fn tree_rows(profile: &Profile, open: &HashSet<u32>, focused: Option<u32>) -> Vec<(u32, usize)> {
    fn walk(profile: &Profile, node: u32, depth: usize, open: &HashSet<u32>, out: &mut Vec<(u32, usize)>) {
        for &child in &profile.nodes[node as usize].children {
            out.push((child, depth));
            if open.contains(&child) {
                walk(profile, child, depth + 1, open, out);
            }
        }
    }
    let mut out = Vec::new();
    if let Some(top) = focused {
        out.push((top, 0));
        if open.contains(&top) {
            walk(profile, top, 1, open, &mut out);
        }
    } else if !profile.nodes.is_empty() {
        walk(profile, 0, 0, open, &mut out);
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Flame,
    Tree,
    Methods,
}

pub struct ProfilerView {
    profile: Profile,
    intel: Entity<Intel>,
    root: Option<PathBuf>,
    pane: Pane,
    zoom: u32,
    /// Focus on Subtree: the node the call tree shows alone, with its callees.
    focused: Option<u32>,
    /// Where a yappi run's profile was read, to show one of its threads.
    source: Option<(WeakEntity<Workspace>, ProfileSpec)>,
    /// The thread shown (its id in `Profile::threads`), else all of them merged.
    thread: Option<u32>,
    /// Where the menu of the threads opened.
    thread_menu: Option<Point<Pixels>>,
    thread_task: Option<Task<()>>,
    /// The call tree's context menu: where it opened and on which node.
    menu: Option<(Point<Pixels>, u32)>,
    /// The flame box or call tree node shown as selected.
    selected: Option<u32>,
    open: HashSet<u32>,
    method: Option<usize>,
    focus: FocusHandle,
    tree_scroll: ScrollHandle,
    /// The source a single click on a flame box opens once no second click follows.
    pending_open: Option<Task<()>>,
}

/// How long a click on a flame box waits for a second one before it opens the source.
pub const DOUBLE_CLICK: std::time::Duration = std::time::Duration::from_millis(400);

impl ProfilerView {
    pub fn new(profile: Profile, intel: Entity<Intel>, root: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let open = hot_path(&profile);
        Self {
            profile,
            intel,
            root,
            pane: Pane::Flame,
            zoom: 0,
            focused: None,
            source: None,
            thread: None,
            thread_menu: None,
            thread_task: None,
            menu: None,
            selected: None,
            open,
            method: None,
            focus: cx.focus_handle(),
            tree_scroll: ScrollHandle::new(),
            pending_open: None,
        }
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    pub fn pane(&self) -> Pane {
        self.pane
    }

    pub fn zoom(&self) -> u32 {
        self.zoom
    }

    pub fn selected(&self) -> Option<u32> {
        self.selected
    }

    pub fn rows(&self) -> Vec<(u32, usize)> {
        tree_rows(&self.profile, &self.open, self.focused)
    }

    pub fn show(&mut self, pane: Pane, cx: &mut Context<Self>) {
        self.pane = pane;
        cx.notify();
    }

    /// The function `node` ran, as shown.
    pub fn name(&self, node: u32) -> &str {
        let frame = self.profile.nodes[node as usize].frame;
        &self.profile.frames[frame as usize].name
    }

    fn in_project(&self, frame: u32) -> bool {
        let f = &self.profile.frames[frame as usize];
        match (&f.file, &self.root) {
            (Some(file), Some(root)) => file.starts_with(root),
            _ => false,
        }
    }

    /// Opens the source of `frame` (an index into the frames) at its line.
    pub fn open_frame(&mut self, frame: u32, cx: &mut Context<Self>) {
        let f = &self.profile.frames[frame as usize];
        let Some(file) = f.file.as_ref().map(|f| f.to_path_buf()).filter(|f| f.is_file()) else { return };
        let pos = f.line.map(|l| Pos::new(l, 0));
        self.intel.update(cx, |i, cx| i.open(file, pos, cx));
    }

    /// A click on a flame box: selects it and, unless a second click follows within
    /// [`DOUBLE_CLICK`], opens its source; a double click zooms into it instead.
    pub fn click_box(&mut self, node: u32, count: usize, cx: &mut Context<Self>) {
        self.selected = Some(node);
        // Opening the source at once would put the editor under the pointer before the second click.
        self.pending_open = None;
        if count >= 2 {
            self.zoom = node;
        } else {
            let frame = self.profile.nodes[node as usize].frame;
            self.pending_open = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(DOUBLE_CLICK).await;
                this.update(cx, |this, cx| {
                    this.pending_open = None;
                    this.open_frame(frame, cx);
                })
                .ok();
            }));
        }
        cx.notify();
    }

    pub fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.zoom = 0;
        cx.notify();
    }

    pub fn thread(&self) -> Option<u32> {
        self.thread
    }

    /// Shows only what `thread` of a yappi run did; `None`: all threads merged.
    pub fn show_thread(&mut self, thread: Option<u32>, cx: &mut Context<Self>) {
        let Some((ws, ProfileSpec::PythonRun { profiler, dir, root, .. })) = self.source.clone() else { return };
        let spec = ProfileSpec::PythonRun { profiler, dir, root, thread };
        let Some(backend) = ws.read_with(cx, |w, _| w.backend().clone()).ok() else { return };
        let read = backend
            .call_trusted(cx, move |host, _| async move { host.blocking(move || ide_profiler::collect(&spec)).await });
        // Only the last pick counts: another one drops this task.
        self.thread_task = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| match result {
                Ok(profile) => {
                    this.open = hot_path(&profile);
                    this.profile = profile;
                    this.thread = thread;
                    (this.zoom, this.focused, this.selected, this.method) = (0, None, None, None);
                    cx.notify();
                }
                Err(e) => {
                    let text = format!("{}: {}", crate::locale::text("Couldn't show that thread"), e.message);
                    ws.update(cx, |w, cx| w.notify(Level::Error, text, cx)).ok();
                }
            })
            .ok();
        }));
    }

    /// `All threads merged` and each thread of the run, busiest first.
    fn thread_label(&self, thread: Option<u32>) -> String {
        match thread.and_then(|id| self.profile.threads.iter().find(|t| t.id == id)) {
            Some(t) => format!("{} ({})", t.name, weight(t.total * 1000., "ms")),
            None => crate::locale::text("All threads merged").to_string(),
        }
    }

    fn thread_menu(&self, at: Point<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let ids: Vec<Option<u32>> =
            std::iter::once(None).chain(self.profile.threads.iter().map(|t| Some(t.id))).collect();
        let rows: Vec<_> =
            ids.iter().enumerate().map(|(i, id)| crate::ctxpop::Row::data(i, self.thread_label(*id))).collect();
        let (pick, close) = (cx.entity(), cx.entity());
        crate::ctxpop::menu(
            "prof-thread",
            at,
            &rows,
            move |i| {
                let (view, thread) = (pick.clone(), ids[i]);
                Box::new(move |_, _, cx| {
                    view.update(cx, |this, cx| {
                        this.thread_menu = None;
                        this.show_thread(thread, cx);
                        cx.notify();
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |this, cx| {
                    this.thread_menu = None;
                    cx.notify()
                })
            },
            cx,
        )
        .into_any_element()
    }

    pub fn focused(&self) -> Option<u32> {
        self.focused
    }

    /// Shows only `node` and its callees in the call tree, opened along the heaviest ones.
    pub fn focus_on(&mut self, node: u32, cx: &mut Context<Self>) {
        self.focused = Some(node);
        self.selected = Some(node);
        self.open.extend(hot_path_from(&self.profile, node));
        self.tree_scroll.scroll_to_item(0);
        cx.notify();
    }

    /// Shows the whole call tree again, with the selection in view.
    pub fn reset_focus(&mut self, cx: &mut Context<Self>) {
        self.focused = None;
        if let Some(row) = self.selected.and_then(|s| self.rows().iter().position(|r| r.0 == s)) {
            self.tree_scroll.scroll_to_item(row);
        }
        cx.notify();
    }

    pub fn toggle(&mut self, node: u32, cx: &mut Context<Self>) {
        if !self.open.remove(&node) {
            self.open.insert(node);
        }
        self.selected = Some(node);
        cx.notify();
    }

    fn on_key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        match self.pane {
            Pane::Flame => {
                if key == "escape" && self.zoom != 0 {
                    self.reset_zoom(cx);
                    cx.stop_propagation();
                }
            }
            Pane::Tree => {
                let rows = self.rows();
                let at = self.selected.and_then(|s| rows.iter().position(|r| r.0 == s));
                let last = rows.len().saturating_sub(1);
                let next = match key {
                    "down" => at.map_or(0, |i| (i + 1).min(last)),
                    "up" => at.map_or(0, |i| i.saturating_sub(1)),
                    "right" | "left" => {
                        if let Some(i) = at {
                            let node = rows[i].0;
                            let has = !self.profile.nodes[node as usize].children.is_empty();
                            if (key == "right") != self.open.contains(&node) && has {
                                self.toggle(node, cx);
                            }
                        }
                        return cx.stop_propagation();
                    }
                    "escape" if self.focused.is_some() => {
                        self.reset_focus(cx);
                        return cx.stop_propagation();
                    }
                    "enter" => {
                        if let Some(i) = at {
                            let frame = self.profile.nodes[rows[i].0 as usize].frame;
                            self.open_frame(frame, cx);
                        }
                        return cx.stop_propagation();
                    }
                    _ => return,
                };
                if let Some(row) = rows.get(next) {
                    self.selected = Some(row.0);
                    self.tree_scroll.scroll_to_item(next);
                    cx.notify();
                }
                cx.stop_propagation();
            }
            Pane::Methods => {
                let last = self.profile.methods.len().saturating_sub(1);
                let next = match key {
                    "down" => self.method.map_or(0, |i| (i + 1).min(last)),
                    "up" => self.method.map_or(0, |i| i.saturating_sub(1)),
                    "enter" => {
                        if let Some(m) = self.method.and_then(|i| self.profile.methods.get(i)) {
                            let frame = m.frame;
                            self.open_frame(frame, cx);
                        }
                        return cx.stop_propagation();
                    }
                    _ => return,
                };
                self.method = Some(next);
                self.tree_scroll.scroll_to_item(next);
                cx.notify();
                cx.stop_propagation();
            }
        }
    }
}

impl Focusable for ProfilerView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn cell(text: String, width: f32) -> Div {
    div().w(px(width)).flex_none().text_right().child(text)
}

impl Render for ProfilerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let p = *theme::palette(cx);
        let total = self.profile.total;
        let unit = self.profile.unit.clone();
        let mode = match self.profile.mode {
            ProfileMode::Cpu => "CPU",
            ProfileMode::Allocations => "Allocations",
            ProfileMode::LiveObjects => "Live objects",
        };
        let summary = format!("{} \u{b7} {mode} \u{b7} {}", self.profile.profiler, weight(total, &unit));
        let tab = |id: &'static str, label: &'static str, which: Pane, cx: &mut Context<Self>| {
            div().debug_selector(move || id.into()).child(
                div()
                    .id(id)
                    .px_2()
                    .py_0p5()
                    .cursor_pointer()
                    .rounded(px(4.))
                    .when(self.pane == which, |d| d.bg(p.tab_selected))
                    .when(self.pane != which, |d| d.hover(|d| d.bg(p.tab_hover)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.focus, cx);
                        this.show(which, cx);
                    })),
            )
        };
        let zoomed = self.zoom != 0;
        let toolbar = div()
            .px_2()
            .py_1()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .border_b_1()
            .border_color(p.border)
            .child(tab("prof-tab-flame", "Flame Graph", Pane::Flame, cx))
            .child(tab("prof-tab-tree", "Call Tree", Pane::Tree, cx))
            .child(tab("prof-tab-methods", "Method List", Pane::Methods, cx))
            .when(self.pane == Pane::Flame && zoomed, |d| {
                d.child(
                    div()
                        .id("prof-reset")
                        .debug_selector(|| "prof-reset".into())
                        .px_2()
                        .py_0p5()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(p.link)
                        .hover(|d| d.bg(p.toolbar_hover))
                        .child("Reset Zoom (Esc)")
                        .on_click(cx.listener(|this, _, _, cx| this.reset_zoom(cx))),
                )
            })
            .when_some(self.focused.filter(|_| self.pane == Pane::Tree), |d, node| {
                let text = crate::locale::message("Focused on {name}", "name", self.name(node));
                d.child(div().min_w_0().truncate().text_color(p.fg_muted).child(text)).child(
                    div()
                        .id("prof-reset-focus")
                        .debug_selector(|| "prof-reset-focus".into())
                        .flex_none()
                        .px_2()
                        .py_0p5()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(p.link)
                        .hover(|d| d.bg(p.toolbar_hover))
                        .child("Reset Focus (Esc)")
                        .on_click(cx.listener(|this, _, _, cx| this.reset_focus(cx))),
                )
            })
            .child(div().flex_1())
            .when(self.source.is_some() && self.profile.threads.len() > 1, |d| {
                d.child(
                    div()
                        .id("prof-threads")
                        .debug_selector(|| "prof-threads".into())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py_0p5()
                        .max_w(relative(0.4))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|d| d.bg(p.toolbar_hover))
                        .child(div().truncate().child(self.thread_label(self.thread)))
                        .child(crate::icons::icon("chevron-down", theme::metrics::ICON, cx))
                        .tooltip(theme::tooltip(crate::locale::text("Thread").to_string()))
                        .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                            this.thread_menu = Some(e.position());
                            cx.notify();
                        })),
                )
            })
            .child(div().text_color(p.fg_muted).truncate().child(summary));
        let threads = self.thread_menu.map(|at| self.thread_menu(at, cx));
        let menu = self.menu.map(|(at, node)| {
            let (pick, close) = (cx.entity(), cx.entity());
            crate::ctxpop::menu(
                "prof-menu",
                at,
                &[crate::ctxpop::Row::item(0, "Focus on Subtree")],
                move |_| {
                    let view = pick.clone();
                    Box::new(move |_, _, cx| {
                        view.update(cx, |this, cx| {
                            this.menu = None;
                            this.focus_on(node, cx)
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element()
        });

        let body = match self.pane {
            Pane::Flame => {
                let boxes = flame(&self.profile, self.zoom);
                let depth = boxes.iter().map(|b| b.depth).max().unwrap_or(0) + 1;
                let children = boxes.into_iter().map(|b| {
                    let node = &self.profile.nodes[b.node as usize];
                    let frame = node.frame;
                    let f = &self.profile.frames[frame as usize];
                    let (bg, border) = if f.kind == ProfileFrameKind::AllocatedType {
                        (p.feedback_success, p.feedback_success_border)
                    } else if self.in_project(frame) {
                        (p.feedback_warning, p.feedback_warning_border)
                    } else {
                        (p.feedback_info, p.feedback_info_border)
                    };
                    let on = self.selected == Some(b.node);
                    let tip = format!(
                        "{}\nTotal {} ({})  Self {}",
                        f.name,
                        weight(node.total, &unit),
                        share(node.total, total),
                        weight(node.self_weight, &unit)
                    );
                    let id = b.node;
                    div()
                        .id(("prof-box", id as usize))
                        .debug_selector(move || format!("prof-box-{id}"))
                        .absolute()
                        .left(relative(b.x0 as f32))
                        .w(relative((b.x1 - b.x0) as f32))
                        .top(px(b.depth as f32 * ROW))
                        .h(px(ROW - 1.))
                        .px_1()
                        .overflow_hidden()
                        .bg(bg)
                        .border_1()
                        .border_color(if on { p.accent } else { border })
                        .text_color(p.fg_strong)
                        .cursor_pointer()
                        .child(div().truncate().child(f.name.clone()))
                        .tooltip(theme::tooltip(tip))
                        .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                            window.focus(&this.focus, cx);
                            this.click_box(id, e.click_count(), cx);
                        }))
                });
                div()
                    .id("prof-flame")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_1()
                    .child(div().relative().w_full().h(px(depth as f32 * ROW)).children(children))
                    .into_any_element()
            }
            Pane::Tree => {
                let header = div()
                    .px_2()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .text_color(p.fg_muted)
                    .border_b_1()
                    .border_color(p.border)
                    .child(div().flex_1().child("Method"))
                    .child(cell("Total".into(), 120.))
                    .child(cell("Self".into(), 120.));
                let rows = self.rows().into_iter().enumerate().map(|(i, (id, depth))| {
                    let node = &self.profile.nodes[id as usize];
                    let open = self.open.contains(&id);
                    let leaf = node.children.is_empty();
                    let on = self.selected == Some(id);
                    let frame = node.frame;
                    let name = self.profile.frames[frame as usize].name.clone();
                    div()
                        .id(("prof-row", i))
                        .debug_selector(move || format!("prof-row-{i}"))
                        .pl(px(8. + 14. * depth as f32))
                        .pr_2()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .cursor_pointer()
                        .when(on, |d| d.bg(theme.list_active))
                        .when(!on, |d| d.hover(|s| s.bg(theme.list_hover)))
                        .child(div().w(px(10.)).flex_none().child(if leaf {
                            ""
                        } else if open {
                            "\u{25be}"
                        } else {
                            "\u{25b8}"
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(self.in_project(frame), |d| d.text_color(p.link))
                                .child(name),
                        )
                        .child(cell(format!("{}  {}", share(node.total, total), weight(node.total, &unit)), 120.))
                        .child(cell(weight(node.self_weight, &unit), 120.))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                window.focus(&this.focus, cx);
                                this.selected = Some(id);
                                this.menu = Some((e.position, id));
                                cx.notify();
                            }),
                        )
                        .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                            window.focus(&this.focus, cx);
                            if e.click_count() >= 2 {
                                this.selected = Some(id);
                                this.open_frame(frame, cx);
                            } else {
                                this.toggle(id, cx);
                            }
                        }))
                });
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(
                        div()
                            .id("prof-tree")
                            .flex_1()
                            .overflow_y_scroll()
                            .track_scroll(&self.tree_scroll)
                            .children(rows),
                    )
                    .into_any_element()
            }
            Pane::Methods => {
                let calls = self.profile.methods.iter().any(|m| m.calls.is_some());
                let header = div()
                    .px_2()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .text_color(p.fg_muted)
                    .border_b_1()
                    .border_color(p.border)
                    .child(div().flex_1().child("Method"))
                    .child(cell("Self".into(), 120.))
                    .child(cell("Total".into(), 120.))
                    .when(calls, |d| d.child(cell("Calls".into(), 80.)));
                let rows = self.profile.methods.iter().enumerate().map(|(i, m)| {
                    let frame = m.frame;
                    let name = self.profile.frames[frame as usize].name.clone();
                    let on = self.method == Some(i);
                    div()
                        .id(("prof-method", i))
                        .debug_selector(move || format!("prof-method-{i}"))
                        .px_2()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .cursor_pointer()
                        .when(on, |d| d.bg(theme.list_active))
                        .when(!on, |d| d.hover(|s| s.bg(theme.list_hover)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(self.in_project(frame), |d| d.text_color(p.link))
                                .child(name),
                        )
                        .child(cell(format!("{}  {}", share(m.self_weight, total), weight(m.self_weight, &unit)), 120.))
                        .child(cell(format!("{}  {}", share(m.total, total), weight(m.total, &unit)), 120.))
                        .when(calls, |d| {
                            d.child(cell(m.calls.map(|c| (c as u64).to_string()).unwrap_or_default(), 80.))
                        })
                        .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                            window.focus(&this.focus, cx);
                            this.method = Some(i);
                            if e.click_count() >= 2 {
                                this.open_frame(frame, cx);
                            }
                            cx.notify();
                        }))
                });
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(
                        div()
                            .id("prof-methods")
                            .flex_1()
                            .overflow_y_scroll()
                            .track_scroll(&self.tree_scroll)
                            .children(rows),
                    )
                    .into_any_element()
            }
        };
        div()
            .id("profiler")
            .key_context("ProfilerView")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| this.on_key(e, cx)))
            .size_full()
            .flex()
            .flex_col()
            .text_sm()
            .bg(p.island)
            .child(toolbar)
            .child(body)
            .children(menu)
            .children(threads)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_profiler::{MethodStat, ProfileFrame, ProfileNode};

    fn frame(name: &str) -> ProfileFrame {
        ProfileFrame { name: name.into(), file: None, line: None, kind: ProfileFrameKind::Code }
    }

    fn config(command: &str, args: &[&str]) -> RunConfig {
        RunConfig {
            id: "c".into(),
            name: "c".into(),
            kind: "shell".into(),
            command: command.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        }
    }

    fn node(frame: u32, total: f64, self_weight: f64, children: Vec<u32>) -> ProfileNode {
        ProfileNode { frame, total, self_weight, children }
    }

    /// all(100) → main(90) → work(80) → {fib(60), log(20)}; main → gc(10, not shown at 0.2% … kept, 10%)
    fn profile() -> Profile {
        Profile {
            profiler: "test".into(),
            unit: "samples".into(),
            mode: ProfileMode::Cpu,
            total: 100.,
            threads: Vec::new(),
            frames: ["all", "main", "work", "fib", "log", "tiny"].map(frame).to_vec(),
            nodes: vec![
                node(0, 100., 0., vec![1]),
                node(1, 100., 10., vec![2, 5]),
                node(2, 80., 0., vec![3, 4]),
                node(3, 60., 60., vec![]),
                node(4, 20., 20., vec![]),
                node(5, 0.1, 0.1, vec![]),
            ],
            methods: vec![MethodStat { frame: 3, self_weight: 60., total: 60., calls: None, primitive_calls: None }],
            calls: vec![],
            without_debug_info: vec![],
        }
    }

    #[test]
    fn the_flame_graph_lays_children_side_by_side() {
        let boxes = flame(&profile(), 0);
        let at = |n: u32| boxes.iter().find(|b| b.node == n).copied();
        assert_eq!(at(0), Some(FlameBox { node: 0, depth: 0, x0: 0., x1: 1. }));
        assert_eq!(at(2).map(|b| (b.depth, b.x0, b.x1)), Some((2, 0., 0.8)));
        let log = at(4).unwrap();
        assert_eq!((log.depth, log.x0), (3, 0.6));
        assert!((log.x1 - 0.8).abs() < 1e-9);
        assert_eq!(at(5), None, "a frame under 0.2% is left out");
        let zoomed = flame(&profile(), 2);
        assert_eq!(zoomed[0], FlameBox { node: 2, depth: 0, x0: 0., x1: 1. });
        assert_eq!(zoomed.iter().find(|b| b.node == 3).map(|b| (b.depth, b.x1)), Some((1, 0.75)));
    }

    #[test]
    fn the_call_tree_opens_the_hot_path() {
        let p = profile();
        let open = hot_path(&p);
        assert_eq!(open, HashSet::from([0, 1, 2, 3]));
        assert_eq!(tree_rows(&p, &open, None), [(1, 0), (2, 1), (3, 2), (4, 2), (5, 1)]);
        assert_eq!(tree_rows(&p, &HashSet::from([0]), None), [(1, 0)]);
    }

    #[test]
    fn a_focused_node_is_the_only_one_at_the_top_of_the_call_tree() {
        let (p, open) = (profile(), HashSet::from([0, 2]));
        assert_eq!(tree_rows(&p, &open, Some(2))[0], (2, 0));
        assert!(tree_rows(&p, &open, Some(2)).contains(&(3, 1)), "its callees under it");
        assert!(!tree_rows(&p, &open, Some(2)).iter().any(|r| r.0 == 1), "nothing of the other branches");
        assert_eq!(tree_rows(&p, &HashSet::new(), Some(2)), [(2, 0)]);
    }

    #[test]
    fn weights_and_shares() {
        assert_eq!(weight(812.4, "ms"), "812 ms");
        assert_eq!(weight(12_500., "ms"), "12.5 s");
        assert_eq!(weight(1204., "samples"), "1204 samples");
        assert_eq!(weight(3. * 1024. * 1024., "bytes"), "3.0 MB");
        assert_eq!(share(25., 200.), "12%");
        assert_eq!(share(1., 200.), "0.5%");
        assert_eq!(share(1., 0.), "0%");
    }

    #[test]
    fn gradle_gets_the_agent_the_jvm_plan_adds() {
        let added = added_jvm_options(
            Some("-Xmx1g"),
            "-Xmx1g \"-agentpath:/opt/a p/lib/libasyncProfiler.so=start,event=cpu,collapsed,file=/o/profile-%p.collapsed\"",
        );
        assert_eq!(
            added,
            ["-agentpath:/opt/a p/lib/libasyncProfiler.so=start,event=cpu,collapsed,file=/o/profile-%p.collapsed"]
        );
        assert_eq!(
            added_jvm_options(None, "-XX:+StartAttachListener -agentpath:/x.so=start"),
            ["-XX:+StartAttachListener", "-agentpath:/x.so=start"]
        );
        let script = gradle_script(&["-agentpath:/x.so=start,file=/o/p-%p.collapsed".into(), "it's".into()]);
        assert!(
            script.contains("def options = ['-agentpath:/x.so=start,file=/o/p-%p.collapsed', 'it\\'s']"),
            "{script}"
        );
        assert!(script.contains("it.name == 'run' || it.name == 'bootRun'"));
    }

    // async-profiler has no Windows build: `ide_profiler` refuses JVM profiling there.
    #[cfg(unix)]
    #[test]
    fn the_gradle_jvms_get_the_agent_alone() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("ap/lib");
        std::fs::create_dir_all(&lib).unwrap();
        let name = if cfg!(target_os = "macos") { "libasyncProfiler.dylib" } else { "libasyncProfiler.so" };
        std::fs::write(lib.join(name), "").unwrap();
        let config = RunConfig {
            id: "t".into(),
            name: "test".into(),
            kind: "gradle".into(),
            command: "./gradlew".into(),
            args: vec!["test".into()],
            cwd: None,
            env: [
                ("ASYNC_PROFILER_HOME".to_owned(), dir.path().join("ap").to_string_lossy().into_owned()),
                ("JAVA_TOOL_OPTIONS".to_owned(), "-Xmx1g".to_owned()),
            ]
            .into(),
            detected: false,
            is_test: true,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let plan = gradle_plan(dir.path(), &config, dir.path(), ProfileMode::Cpu).unwrap();
        let ProfilePrepared::Ready { launch, .. } = plan else { panic!("{plan:?}") };
        assert_eq!(launch.args[0], "--init-script");
        assert_eq!(launch.env.get("JAVA_TOOL_OPTIONS").map(String::as_str), Some("-Xmx1g"), "Gradle's own");
        let script = std::fs::read_to_string(dir.path().join(GRADLE_SCRIPT)).unwrap();
        let options = script.lines().find(|l| l.starts_with("def options")).unwrap();
        assert!(options.starts_with("def options = ['-agentpath:") && !options.contains("', '"), "{options}");
    }

    #[test]
    fn profile_is_offered_for_runtimes_with_a_profiler() {
        assert!(supports(&config("./gradlew", &["run"])));
        assert!(supports(&config("gradle", &[":app:test"])));
        assert!(!supports(&config("./gradlew", &["build"])));
        assert!(supports(&config("/usr/bin/java", &["-jar", "a.jar"])));
        assert!(supports(&config("python3", &["main.py"])));
        assert!(supports(&config("/p/.venv/bin/pytest", &["tests"])));
        assert!(supports(&config("uv", &["run", "-m", "tasks"])));
        assert!(!supports(&config("uv", &["sync"])));
        assert!(supports(&config("node", &["index.js"])));
        assert!(!supports(&config("make", &[])));
        assert!(supports_allocations(&config("./gradlew", &["run"])));
        assert!(!supports_allocations(&config("node", &["index.js"])));
        assert_eq!(supports_allocations(&config("python3", &["main.py"])), !cfg!(windows));
    }

    #[test]
    fn a_recorded_run_names_its_recording_folder() {
        let java = "-XX:StartFlightRecording=name=openidea,settings=profile,filename=/c/profiles/1/recording.jfr";
        assert_eq!(recording_dir(&config("java", &[java, "App"])), Some("/c/profiles/1".into()));
        let gradle = config("./gradlew", &["--init-script", "/c/profiles/2/jfr.init.gradle", "run"]);
        assert_eq!(recording_dir(&gradle), Some("/c/profiles/2".into()));
        assert_eq!(recording_dir(&config("java", &["App"])), None);
    }

    #[test]
    fn a_rust_profile_without_debug_info_offers_line_tables_for_its_cargo_profile() {
        let config = |args: &[&str]| RunConfig {
            id: "c".into(),
            name: "c".into(),
            kind: "cargo".into(),
            command: "cargo".into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let release = config(&["run", "--release", "--", "--profile", "x"]);
        assert_eq!(cargo_profile(&release).as_deref(), Some("release"));
        assert_eq!(debug_info_env(&release), Some(("CARGO_PROFILE_RELEASE_DEBUG".into(), "line-tables-only".into())));
        let custom = config(&["+nightly", "run", "--profile=fast-dev"]);
        assert_eq!(debug_info_env(&custom).unwrap().0, "CARGO_PROFILE_FAST_DEV_DEBUG");
        assert_eq!(cargo_profile(&config(&["run"])).as_deref(), Some("dev"));
        let python = RunConfig { command: "python3".into(), ..config(&["main.py"]) };
        assert_eq!(debug_info_env(&python), None);

        let mut p = profile();
        assert_eq!(debug_info_note(&p, Some(&release)), None);
        p.without_debug_info = vec![PathBuf::from("/p/target/release/app").into()];
        let note = debug_info_note(&p, Some(&release)).unwrap();
        assert!(note.starts_with("app was built without debug info (the release profile)"), "{note}");
        assert!(debug_info_note(&p, Some(&python)).unwrap().ends_with("Rebuild it with -g."));
    }
}
