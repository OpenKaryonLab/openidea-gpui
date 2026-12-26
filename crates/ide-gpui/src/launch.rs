//! Run configuration -> DAP launch configuration. A port of the rules of `src/features/debugger/launch.ts`
//! for the adapters this front end supports: native programs and cargo (lldb-dap, codelldb, gdb), debugpy,
//! js-debug (Node), delve and rdbg (Ruby). Everything else answers with a message instead of a guess.

use ide_core::host_path::is_absolute_anywhere;
use ide_dap::LaunchConfig;
use ide_run::RunConfig;
use serde_json::{Map, Value, json};
use std::path::Path;

pub(crate) fn join(base: &str, p: &str) -> String {
    if is_absolute_anywhere(p) {
        return p.to_owned();
    }
    let rel = p.strip_prefix("./").unwrap_or(p);
    if rel == "." || rel.is_empty() {
        base.to_owned()
    } else {
        format!("{}/{rel}", base.strip_suffix('/').unwrap_or(base))
    }
}

/// A command with a directory part is resolved against `cwd`; a bare name stays for the PATH lookup.
fn resolve_command(cmd: &str, cwd: &str) -> String {
    if cmd.contains(['/', '\\']) { join(cwd, cmd) } else { cmd.to_owned() }
}

fn command_name(cmd: &str) -> &str {
    let name = cmd.rsplit(['/', '\\']).next().unwrap_or(cmd);
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".exe") || lower.ends_with(".cmd") { &name[..name.len() - 4] } else { name }
}

fn split_at_dash_dash(args: &[String]) -> (&[String], &[String]) {
    match args.iter().position(|a| a == "--") {
        Some(i) => (&args[..i], &args[i + 1..]),
        None => (args, &[]),
    }
}

fn base(rc: &RunConfig, adapter: &str, cwd: &str) -> LaunchConfig {
    LaunchConfig {
        name: rc.name.clone(),
        adapter: adapter.to_owned(),
        request: "launch".into(),
        program: None,
        args: Vec::new(),
        cwd: Some(std::path::PathBuf::from(cwd).into()),
        env: rc.env.clone(),
        extra_json: None,
    }
}

fn env_strings(rc: &RunConfig) -> Vec<String> {
    rc.env.iter().map(|(k, v)| format!("{k}={v}")).collect()
}

/// The cargo build flags of a `cargo nextest run` line and its positional test filters; nextest's own flags drop out.
fn nextest_cargo_flags(args: &[String]) -> (Vec<String>, Vec<String>) {
    const VALUE: [&str; 12] = [
        "-p",
        "--package",
        "--exclude",
        "--bin",
        "--test",
        "--example",
        "--bench",
        "--features",
        "-F",
        "--target",
        "--manifest-path",
        "--target-dir",
    ];
    const FLAG: [&str; 17] = [
        "--workspace",
        "--all",
        "--lib",
        "--bins",
        "--tests",
        "--examples",
        "--benches",
        "--all-targets",
        "--all-features",
        "--no-default-features",
        "--release",
        "-r",
        "--locked",
        "--offline",
        "--frozen",
        "--ignore-rust-version",
        "--future-incompat-report",
    ];
    const NEXTEST_FLAG: [&str; 12] = [
        "--no-fail-fast",
        "--fail-fast",
        "--no-capture",
        "--nocapture",
        "-v",
        "--verbose",
        "--hide-progress-bar",
        "--no-output-indent",
        "--ignore-default-filter",
        "--cargo-quiet",
        "--cargo-verbose",
        "--no-run",
    ];
    let (mut cargo, mut filters) = (Vec::new(), Vec::new());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let name = a.split_once('=').map_or(a.as_str(), |(n, _)| n);
        if name == "--cargo-profile" {
            cargo.push("--profile".to_owned());
            cargo.extend(a.split_once('=').map(|(_, v)| v.to_owned()).or_else(|| it.next().cloned()));
        } else if VALUE.contains(&name) {
            cargo.push(a.clone());
            if name == a {
                cargo.extend(it.next().cloned());
            }
        } else if FLAG.contains(&name) {
            cargo.push(a.clone());
        } else if !a.starts_with('-') {
            filters.push(a.clone());
        } else if name == a && !NEXTEST_FLAG.contains(&name) {
            // shortcut: an unknown nextest flag is taken to have a value; add value-less ones to NEXTEST_FLAG when a nextest release brings new boolean flags
            it.next();
        }
    }
    (cargo, filters)
}

/// The value of `flag` in `args`, as `--flag value` or `--flag=value`.
fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().enumerate().find_map(|(i, a)| match a.strip_prefix(flag)? {
        "" => args.get(i + 1).map(String::as_str),
        rest => rest.strip_prefix('='),
    })
}

fn cargo_launch(rc: &RunConfig, cwd: &str, adapter: &str) -> LaunchConfig {
    let (cargo_args, program_args) = split_at_dash_dash(&rc.args);
    let (sub, rest) = cargo_args.split_first().map_or(("", &[][..]), |(s, r)| (s.as_str(), r));
    let (sub, rest) = match (sub, rest.split_first()) {
        // `cargo +nightly …`: the toolchain stays in front.
        (toolchain, Some((s, r))) if toolchain.starts_with('+') => (s.as_str(), r),
        _ => (sub, rest),
    };
    let toolchain = cargo_args.first().filter(|a| a.starts_with('+')).map(String::as_str);
    let mut harness: Vec<String> = Vec::new();
    let cargo = if sub == "test" || sub == "nextest" {
        // nextest builds the same test binaries as `cargo test`; its own `run` subcommand is not an argument.
        let rest = if sub == "nextest" { rest.strip_prefix(&["run".to_owned()][..]).unwrap_or(rest) } else { rest };
        let (rest, filters) = if sub == "nextest" { nextest_cargo_flags(rest) } else { (rest.to_vec(), Vec::new()) };
        harness.extend(filters);
        let args: Vec<&str> = toolchain
            .into_iter()
            .chain(["test", "--no-run"])
            .chain(rest.iter().map(String::as_str).filter(|a| *a != "--no-run"))
            .collect();
        json!({ "args": args })
    } else if sub == "bench" {
        // Built without optimisation unless a profile is chosen, so breakpoints bind; the harness benchmarks only
        // with `--bench`, which `cargo bench` passes it.
        let profile = rest.iter().any(|a| a == "--release" || a == "--profile" || a.starts_with("--profile="));
        let args: Vec<&str> = toolchain
            .into_iter()
            .chain(["bench", "--no-run"])
            .chain((!profile).then_some(["--profile", "dev"]).into_iter().flatten())
            .chain(rest.iter().map(String::as_str).filter(|a| *a != "--no-run"))
            .collect();
        // The harness of the target the arguments select; the library's without a selection.
        let selected = ["bench", "bin", "test", "example"]
            .into_iter()
            .find_map(|kind| flag_value(rest, &format!("--{kind}")).map(|name| (kind, name)));
        let filter = match selected {
            Some((kind, name)) => json!({ "name": name, "kind": kind }),
            None => json!({ "kind": "lib" }),
        };
        harness.push("--bench".to_owned());
        json!({ "args": args, "filter": filter })
    } else {
        let after = |flag: &str| rest.iter().position(|a| a == flag).and_then(|i| rest.get(i + 1));
        let filter = if let Some(name) = after("--bin") {
            json!({ "name": name, "kind": "bin" })
        } else if let Some(name) = after("--example") {
            json!({ "name": name, "kind": "example" })
        } else {
            json!({ "kind": "bin" })
        };
        let args: Vec<&str> = toolchain.into_iter().chain(["build"]).chain(rest.iter().map(String::as_str)).collect();
        json!({ "args": args, "filter": filter })
    };
    let mut extra = json!({ "cargo": cargo });
    if adapter == "codelldb" {
        extra["sourceLanguages"] = json!(["rust"]);
    }
    if adapter == "lldb-dap" {
        extra["env"] = json!(env_strings(rc));
    }
    harness.extend(program_args.iter().cloned());
    LaunchConfig { args: harness, extra_json: Some(extra.to_string()), ..base(rc, adapter, cwd) }
}

/// Rust values without the toolchain's formatters (Show Raw Rust Values): their lldb category is turned off once the
/// program is launched, after lldb-dap or CodeLLDB loaded them.
pub fn raw_rust_values(launch: &mut LaunchConfig) {
    let mut extra: serde_json::Value =
        launch.extra_json.as_deref().and_then(|e| serde_json::from_str(e).ok()).unwrap_or_else(|| json!({}));
    let command = json!(format!("type category disable {}", ide_dap::rust_formatters::CATEGORY));
    match extra.get_mut("postRunCommands") {
        Some(serde_json::Value::Array(list)) => list.push(command),
        _ => extra["postRunCommands"] = json!([command]),
    }
    launch.extra_json = Some(extra.to_string());
}

fn native_launch(rc: &RunConfig, cwd: &str, adapter: &str) -> LaunchConfig {
    let mut out = base(rc, adapter, cwd);
    out.program = Some(resolve_command(&rc.command, cwd));
    out.args = rc.args.clone();
    // `swift run [flags] <product> <args…>`: the product its before launch build left behind, found by the
    // host with `swift build [flags] --show-bin-path`.
    let product = rc.extras.params.get("product").filter(|_| rc.kind == "swiftpm");
    let swiftpm = product.and_then(|p| swift_run_product_at(&rc.args, p).map(|at| (p, at))).map(|(product, at)| {
        let program = rc.extras.params.get("program").filter(|p| !p.is_empty()).unwrap_or(product);
        out.program = Some(join(cwd, program));
        out.args = rc.args[at + 1..].to_vec();
        let build: Vec<&String> = rc.args[1..at].iter().filter(|a| *a != "--skip-build").collect();
        json!({ "product": product, "buildArgs": build })
    });
    let mut extra = Map::new();
    if adapter == "lldb-dap" {
        extra.insert("env".into(), json!(env_strings(rc)));
        if rc.kind == "rustc" {
            extra.insert("rustFormatters".into(), json!(true));
        }
        let param = |name: &str| rc.extras.params.get(name).filter(|v| !v.is_empty());
        // The debugger of the CMake profile's toolchain: the host runs it.
        if let Some(debugger) = param("debugger") {
            extra.insert(ide_dap::native::ADAPTER_COMMAND.into(), json!(debugger));
        }
        // A symlinked checkout: the binary names the canonical sources, the editor the ones it opened.
        if let (Some(from), Some(to)) = (param("cmakeSourceRoot"), param("cmakeCanonicalSourceRoot"))
            && from != to
        {
            extra.insert("sourceMap".into(), json!([[from, to]]));
        }
    }
    // The host refuses a target built in a container: nothing debugs there yet.
    if let Some(toolchain) = rc.extras.params.get("cmakeToolchain") {
        extra.insert(ide_host::ops::debug::CMAKE_TOOLCHAIN.into(), json!(toolchain));
    }
    if let Some(spm) = swiftpm {
        extra.insert("swiftpm".into(), spm);
    }
    if !extra.is_empty() {
        out.extra_json = Some(Value::Object(extra).to_string());
    }
    out
}

/// Where `swift run [options] <product>` names `product`: the first operand after the subcommand and its options.
fn swift_run_product_at(args: &[String], product: &str) -> Option<usize> {
    const WITH_VALUE: [&str; 12] = [
        "-c",
        "--configuration",
        "--scratch-path",
        "--build-path",
        "--package-path",
        "--triple",
        "--swift-sdk",
        "--sdk",
        "-Xswiftc",
        "-Xcc",
        "-Xlinker",
        "-Xcxx",
    ];
    let start = usize::from(args.first().is_some_and(|a| a == "run"));
    let mut i = start;
    while let Some(a) = args.get(i) {
        if a == "--" {
            return None;
        }
        if !a.starts_with('-') {
            return (a == product).then_some(i);
        }
        i += if WITH_VALUE.contains(&a.as_str()) { 2 } else { 1 };
    }
    None
}

fn is_python(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.strip_prefix("python").is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

fn system_python() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}

fn python_for(rc: &RunConfig, cwd: &str) -> String {
    let cmd = &rc.command;
    if is_python(command_name(cmd)) {
        return resolve_command(cmd, cwd);
    }
    // A venv tool such as `.venv/bin/pytest`: the interpreter next to it.
    let dir_end = cmd.rfind(['/', '\\']).map_or(0, |i| i + 1);
    if dir_end > 0 {
        let python = if cfg!(windows) { "python.exe" } else { "python" };
        return resolve_command(&format!("{}{python}", &cmd[..dir_end]), cwd);
    }
    system_python().to_owned()
}

const PYTHON_RUNNERS: [&str; 6] = ["uv", "poetry", "pdm", "pipenv", "hatch", "rye"];

const RUNNER_VALUE_OPTIONS: [&str; 12] = [
    "--with",
    "--with-editable",
    "--with-requirements",
    "--project",
    "--directory",
    "--python",
    "--package",
    "--extra",
    "--group",
    "--env-file",
    "--index",
    "--index-url",
];

/// Index of what `run` runs, past the manager's own options (`run --with rich --no-sync app.py`).
fn runner_options_end(args: &[String]) -> usize {
    let mut i = 1;
    while i < args.len() && args[i].starts_with('-') && args[i] != "-m" && args[i] != "--module" {
        i += if RUNNER_VALUE_OPTIONS.contains(&args[i].as_str()) { 2 } else { 1 };
    }
    i.min(args.len())
}

fn debugpy_launch(rc: &RunConfig, cwd: &str) -> LaunchConfig {
    let mut out = base(rc, "debugpy", cwd);
    let mut extra = Map::new();
    extra.insert("python".into(), json!(python_for(rc, cwd)));
    extra.insert("console".into(), json!("integratedTerminal"));
    extra.insert("justMyCode".into(), json!(true));
    extra.insert("subProcess".into(), json!(true));
    let name = command_name(&rc.command);
    let mut args = rc.args.clone();
    let mut tool = (!is_python(name)).then(|| name.to_owned());
    let at = if PYTHON_RUNNERS.contains(&name) && args.first().is_some_and(|a| a == "run") {
        runner_options_end(&args)
    } else {
        0
    };
    if at > 0 && at < args.len() {
        // The debuggee runs through the manager to get the project's environment; the adapter's
        // own launcher needs a plain interpreter.
        let named = is_python(&args[at]);
        let mut python = vec![resolve_command(&rc.command, cwd)];
        python.extend(args[..at].iter().cloned());
        python.push(if named { args[at].clone() } else { "python".to_owned() });
        extra.insert("python".into(), json!(python));
        extra.insert("debugLauncherPython".into(), json!(system_python()));
        args.drain(..if named { at + 1 } else { at });
        if args.first().is_some_and(|a| a == "--module") {
            args[0] = "-m".into();
        }
        tool = match args.first() {
            Some(first) if !named && first != "-m" && !first.ends_with(".py") => Some(first.clone()),
            _ => None,
        };
        if tool.is_some() {
            args.remove(0);
        }
    }
    if tool.is_none() {
        let mut flags = 0;
        while let Some(flag) = args.get(flags).filter(|a| a.starts_with('-') && *a != "-m" && *a != "-c") {
            flags += if matches!(flag.as_str(), "-X" | "-W") { 2 } else { 1 };
        }
        let flags = flags.min(args.len());
        if flags > 0 {
            extra.insert("pythonArgs".into(), json!(args.drain(..flags).collect::<Vec<_>>()));
        }
        if args.first().is_some_and(|a| a == "-c") && args.len() > 1 {
            extra.insert("code".into(), json!(args[1]));
            args.drain(..2);
        }
    }
    if let Some(tool) = tool {
        extra.insert("module".into(), json!(if tool == "django-admin" { "django" } else { &tool }));
        out.args = args;
    } else if extra.contains_key("code") {
        out.args = args;
    } else if args.first().is_some_and(|a| a == "-m") && args.len() > 1 {
        extra.insert("module".into(), json!(args[1]));
        out.args = args[2..].to_vec();
    } else if let Some(script) = args.first() {
        out.program = Some(join(cwd, script));
        if script.ends_with("manage.py") {
            extra.insert("django".into(), json!(true));
        }
        out.args = args[1..].to_vec();
    }
    if extra.get("module") == Some(&json!("django")) {
        extra.insert("django".into(), json!(true));
    }
    out.extra_json = Some(Value::Object(extra).to_string());
    out
}

fn js_debug_launch(rc: &RunConfig, cwd: &str) -> LaunchConfig {
    let mut out = base(rc, "js-debug", cwd);
    let mut extra = json!({
        "type": "pwa-node",
        "console": "integratedTerminal",
        "skipFiles": ["<node_internals>/**", "**/node_modules/**"],
        "autoAttachChildProcesses": true,
    });
    let name = command_name(&rc.command);
    match rc.args.first() {
        Some(script) if name == "node" && !script.starts_with('-') => {
            out.program = Some(join(cwd, script));
            out.args = rc.args[1..].to_vec();
            // The Node.js the configuration picked, not PATH's.
            if rc.command != name {
                extra["runtimeExecutable"] = json!(resolve_command(&rc.command, cwd));
            }
        }
        _ => {
            extra["runtimeExecutable"] = json!(rc.command);
            extra["runtimeArgs"] = json!(in_one_process(rc));
        }
    }
    // A program compiled by tsc: js-debug looks for its source maps where the TypeScript project writes its output,
    // which need not be below the working directory.
    let script = out
        .program
        .clone()
        .or_else(|| rc.args.iter().find(|a| !a.starts_with('-') && is_js_output(a)).map(|a| join(cwd, a)));
    if let Some(out_dir) =
        script.as_deref().filter(|s| is_js_output(s)).and_then(|s| ts_out_dir_of(Path::new(s), Path::new(cwd)))
    {
        let out_dir = out_dir.to_string_lossy().replace('\\', "/");
        extra["sourceMaps"] = json!(true);
        extra["outFiles"] = json!([format!("{out_dir}/**/*.(m|c|)js"), "!**/node_modules/**"]);
    }
    out.extra_json = Some(extra.to_string());
    out
}

/// A Jest or Vitest run under the debugger keeps its tests in one process, so a breakpoint in a test or in the code
/// it tests is hit (js-debug attaches to child processes, not to Jest's workers).
fn in_one_process(rc: &RunConfig) -> Vec<String> {
    let mut args = rc.args.clone();
    let runner = rc.extras.test_runner.as_deref().or_else(|| {
        let name = command_name(&rc.command);
        let tool =
            if matches!(name, "npx" | "bunx" | "yarn") { rc.args.first().map(String::as_str) } else { Some(name) };
        tool.filter(|t| matches!(*t, "jest" | "vitest"))
    });
    match runner {
        Some("jest") if !args.iter().any(|a| a == "--runInBand" || a == "-i") => args.push("--runInBand".into()),
        Some("vitest") if !args.iter().any(|a| a.starts_with("--no-file-parallelism")) => {
            args.push("--no-file-parallelism".into())
        }
        _ => {}
    }
    args
}

fn is_js_output(path: &str) -> bool {
    [".js", ".mjs", ".cjs"].iter().any(|e| path.ends_with(e))
}

/// The `outDir` that holds `program`, of the nearest TypeScript project above the working directory `cwd` or above
/// `program` itself.
fn ts_out_dir_of(program: &Path, cwd: &Path) -> Option<std::path::PathBuf> {
    let clean = |path: &Path| {
        let mut out = std::path::PathBuf::new();
        for part in path.components() {
            match part {
                std::path::Component::ParentDir => {
                    out.pop();
                }
                std::path::Component::CurDir => {}
                part => out.push(part),
            }
        }
        out
    };
    let (program, cwd) = (clean(program), clean(cwd));
    cwd.ancestors().chain(program.ancestors().skip(1)).find_map(|dir| {
        let config = dir.join("tsconfig.json");
        let out = config.is_file().then(|| ide_build::compile::ts_out_dir(&config)).flatten()?;
        program.starts_with(&out).then_some(out)
    })
}

const BOOL_FLAGS: [&str; 14] = [
    "-a",
    "-n",
    "-race",
    "-msan",
    "-asan",
    "-cover",
    "-linkshared",
    "-modcacherw",
    "-buildvcs",
    "-trimpath",
    "-v",
    "-work",
    "-x",
    "-json",
];

fn format_args(args: &[String]) -> String {
    let quote = |a: &String| match a {
        a if a.is_empty() => "''".to_owned(),
        a if a.contains(|c: char| c.is_whitespace() || "'\"\\$`".contains(c)) => {
            format!("'{}'", a.replace('\'', "'\\''"))
        }
        a => a.clone(),
    };
    args.iter().map(quote).collect::<Vec<_>>().join(" ")
}

fn delve_launch(rc: &RunConfig, cwd: &str) -> LaunchConfig {
    let mut out = base(rc, "delve", cwd);
    let (sub, rest) = rc.args.split_first().map_or(("", &[][..]), |(s, r)| (s.as_str(), r));
    let test = sub == "test";
    let (mut flags, mut test_flags, mut targets, mut program_args) =
        (Vec::new(), Vec::new(), Vec::<String>::new(), Vec::new());
    let mut i = 0;
    while i < rest.len() {
        // Go takes a flag with one dash or two.
        let a = &match rest[i].strip_prefix("--") {
            Some(name) if !name.is_empty() => format!("-{name}"),
            _ => rest[i].clone(),
        };
        i += 1;
        if a == "--" || (test && a == "-args") {
            program_args = rest[i..].to_vec();
            break;
        }
        let body = a.strip_prefix('-').map(|b| b.strip_prefix("test.").unwrap_or(b));
        let (name, value) = body.map_or(("", None), |b| match b.split_once('=') {
            Some((n, v)) => (n, Some(v)),
            None => (b, None),
        });
        if test
            && matches!(name, "short" | "failfast" | "benchmem" | "fullpath" | "artifacts" | "v")
            && value.is_none_or(|_| a.contains('='))
        {
            test_flags.push(if a.starts_with("-test.") { a.clone() } else { a.replacen('-', "-test.", 1) });
        } else if test
            && matches!(
                name,
                "run"
                    | "skip"
                    | "bench"
                    | "benchtime"
                    | "count"
                    | "timeout"
                    | "parallel"
                    | "cpu"
                    | "list"
                    | "fuzz"
                    | "fuzztime"
                    | "fuzzminimizetime"
            )
        {
            let value = value.map(str::to_owned).or_else(|| {
                i += 1;
                rest.get(i - 1).cloned()
            });
            if let Some(value) = value {
                test_flags.extend([format!("-test.{name}"), value]);
            }
        } else if a.starts_with('-') {
            if test && (a == "-json" || a == "-c") {
                continue;
            }
            flags.push(a.clone());
            if !a.contains('=') && !BOOL_FLAGS.contains(&a.as_str()) && a != "-c" && i < rest.len() {
                flags.push(rest[i].clone());
                i += 1;
            }
        } else if sub == "run"
            && !targets.is_empty()
            && !(a.ends_with(".go") && targets.iter().all(|t| t.ends_with(".go")))
        {
            program_args = rest[i - 1..].to_vec();
            break;
        } else {
            targets.push(a.clone());
        }
    }
    let target = targets.first().cloned().unwrap_or_else(|| ".".into());
    out.program = Some(if !target.starts_with('.') && !is_absolute_anywhere(&target) && !target.ends_with(".go") {
        target
    } else {
        join(cwd, &target)
    });
    out.args = test_flags.into_iter().chain(program_args).collect();
    let mut extra = json!({
        "mode": if test { "test" } else { "debug" },
        "__goToolArgs": flags,
        "__goTargets": if targets.is_empty() { vec![".".to_owned()] } else { targets },
        "__goBuildDir": cwd,
        "__goExecutable": resolve_command(&rc.command, cwd),
        "__goUseTags": rc.extras.params.get("useTags").is_none_or(|v| v != "false"),
    });
    if !flags.is_empty() {
        extra["buildFlags"] = json!(format_args(&flags));
    }
    // Delve builds in its own directory: the program's directory goes to the launch request, not to the adapter.
    if let Some(dir) = rc.extras.params.get("workDir") {
        extra["cwd"] = json!(dir);
    }
    out.extra_json = Some(extra.to_string());
    out
}

/// rdbg starts the command itself (`rdbg -c -- <command> <args>`, through the bundle in a Bundler project): the
/// host puts the program and its arguments on rdbg's command line (web: the generic launch of `launchConfigFor`).
fn rdbg_launch(rc: &RunConfig, cwd: &str) -> Result<LaunchConfig, String> {
    let (command, args) = rake_test_in_process(rc)?.unwrap_or_else(|| (rc.command.clone(), rc.args.clone()));
    Ok(LaunchConfig { program: Some(resolve_command(&command, cwd)), args, ..base(rc, "rdbg", cwd) })
}

/// Fixed code only. Rake receives the task name and variables as separate arguments.
const RUBY_TEST_LOADER: &str = include_str!("rake_debug.rb");

/// The path of [`RUBY_TEST_LOADER`], written once per content: a `-e` script would lose its line breaks to the
/// `.bat` shims of Windows (`bundle.bat`).
fn ruby_test_loader() -> Result<String, String> {
    let dir = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("openidea").join("ruby");
    write_ruby_test_loader(&dir).map(|file| file.to_string_lossy().into_owned())
}

/// Writes [`RUBY_TEST_LOADER`] under `dir` unless it is there; launches that write it at once each use a temporary
/// file of their own.
fn write_ruby_test_loader(dir: &Path) -> Result<std::path::PathBuf, String> {
    use std::hash::{Hash, Hasher};
    static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    RUBY_TEST_LOADER.hash(&mut h);
    let file = dir.join(format!("rake_debug-{:016x}.rb", h.finish()));
    let written = || std::fs::read_to_string(&file).is_ok_and(|t| t == RUBY_TEST_LOADER);
    if !written() {
        let write = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = file.with_extension(format!("{}-{write}.tmp", std::process::id()));
        std::fs::create_dir_all(dir)
            .and_then(|()| std::fs::write(&tmp, RUBY_TEST_LOADER))
            .and_then(|()| std::fs::rename(&tmp, &file))
            .or_else(|e| {
                let _ = std::fs::remove_file(&tmp);
                if written() { Ok(()) } else { Err(e) }
            })
            .map_err(|e| format!("Could not write the Rake test loader {}: {e}", file.display()))?;
    }
    Ok(file)
}

/// `rake` (or `bundle exec rake`) with its task and the rest of its arguments.
fn rake_task(rc: &RunConfig) -> Option<(bool, &String, &[String])> {
    let bundled = command_name(&rc.command) == "bundle";
    let rest = if bundled { rc.args.strip_prefix(&["exec".to_owned()][..])? } else { &rc.args[..] };
    let rest = if bundled { rest.strip_prefix(&["rake".to_owned()][..])? } else { rest };
    if !bundled && command_name(&rc.command) != "rake" {
        return None;
    }
    let (task, vars) = rest.split_first()?;
    Some((bundled, task, vars))
}

/// `program` next to `launcher` (`/opt/rubies/3.3/bin/rake` → `/opt/rubies/3.3/bin/ruby`), else on `PATH`.
fn sibling(launcher: &str, program: &str) -> String {
    match launcher.rfind(['/', '\\']) {
        Some(i) => {
            let exe = if command_name(launcher).len() + i + 1 < launcher.len() { ".exe" } else { "" };
            format!("{}{program}{exe}", &launcher[..=i])
        }
        None => program.to_owned(),
    }
}

/// Rake's TestTask runs the tests in a child Ruby that rdbg does not follow. Keep the task in
/// charge of file selection and setup, then load the tests in the debugger's Ruby. For RSpec,
/// run the examples directly as its Rake task does.
fn rake_test_in_process(rc: &RunConfig) -> Result<Option<(String, Vec<String>)>, String> {
    let Some((bundled, task, vars)) = rake_task(rc) else { return Ok(None) };
    let (tool, mut args) = match task.as_str() {
        "test" => {
            let mut args = vec![ruby_test_loader()?, "test".to_owned()];
            args.extend_from_slice(vars);
            ("ruby", args)
        }
        "spec" => {
            let mut files = None;
            let mut options = Vec::new();
            for var in vars {
                if let Some(value) = var.strip_prefix("SPEC=") {
                    files = Some(value.to_owned());
                } else {
                    let Some(opts) = var.strip_prefix("SPEC_OPTS=") else { return Ok(None) };
                    options.extend(crate::testtree::rake_words(opts));
                }
            }
            options.extend(files);
            ("rspec", options)
        }
        _ => return Ok(None),
    };
    if bundled {
        args.splice(0..0, ["exec".to_owned(), tool.to_owned()]);
        Ok(Some((rc.command.clone(), args)))
    } else {
        Ok(Some((sibling(&rc.command, tool), args)))
    }
}

/// Why `rc` cannot be debugged though it names a debugger, or `None`.
fn unsupported_reason(rc: &RunConfig, adapter: &str) -> Option<String> {
    let name = command_name(&rc.command);
    let unsupported = |what: &str| Some(format!("Debugging {what} is not supported yet in this editor."));
    if adapter == "java-debug" {
        return unsupported("Java configurations without a main class to launch (Maven and Gradle tasks)");
    }
    if adapter == "js-debug" && (rc.kind == "bun" || (name == "bun" && rc.kind != "npm")) {
        return Some(
            "Bun's inspector speaks the WebKit Inspector protocol, which the JavaScript debugger (vscode-js-debug) can't attach to."
                .into(),
        );
    }
    if adapter == "js-debug" && (rc.kind == "deno" || name == "deno") {
        return unsupported("Deno");
    }
    if adapter == "rdbg"
        && let Some((_, task, _)) = rake_task(rc)
        && (task.ends_with(":test")
            || task.ends_with(":spec")
            || task.starts_with("test:")
            || task.starts_with("spec:"))
    {
        return Some(format!(
            "The Rake task `{task}` runs its tests in another Ruby process, which the debugger does not follow. \
             Debug `rake test`, `rake spec` or a test from the gutter instead."
        ));
    }
    None
}

/// A Go configuration of the form as the command line Delve builds: a build becomes `run` with its program
/// arguments, in the module folder (or the chosen directory); the build tags stay among the tool flags.
pub(crate) fn go_form_plain(rc: &RunConfig, root: &str) -> RunConfig {
    let p = &rc.extras.params;
    let get = |k: &str| p.get(k).map_or("", String::as_str);
    let mut plain = rc.clone();
    let mut cwd = join(root, if get("module").is_empty() { "." } else { get("module") });
    if get("scope") == "directory" {
        cwd = join(&cwd, get("target"));
        if let Some(arg) = plain.args.iter_mut().skip(1).find(|a| a.as_str() == get("target")) {
            *arg = ".".into();
        }
    }
    if matches!(get("goKind"), "build" | "run") {
        let program: Vec<String> = serde_json::from_str(get("programArgv")).unwrap_or_default();
        if get("goKind") == "build" {
            if let Some(op) = plain.args.first_mut() {
                *op = "run".into();
            }
        } else if plain.args.ends_with(&program) {
            plain.args.truncate(plain.args.len() - program.len());
        }
        if !program.is_empty() {
            plain.args.push("--".into());
            plain.args.extend(program);
        }
    }
    for (key, field) in [("GOOS", "goos"), ("GOARCH", "goarch")] {
        if !get(field).trim().is_empty() {
            plain.env.insert(key.into(), get(field).trim().to_owned());
        }
    }
    if !get("executable").is_empty() {
        plain.command = get("executable").to_owned();
    }
    plain.cwd = Some(std::path::PathBuf::from(cwd).into());
    let work_dir = join(root, get("workDir").trim());
    plain.extras.params.retain(|k, _| k == "useTags");
    if !get("workDir").trim().is_empty() {
        plain.extras.params.insert("workDir".into(), work_dir);
    }
    plain
}

/// A Go Remote configuration attaches to the Delve server at its address; a Go Core Dump one opens its dump with the
/// executable that wrote it.
fn go_remote_or_core(rc: &RunConfig, root: &str) -> Option<Result<LaunchConfig, String>> {
    let q = &rc.extras.params;
    let get = |key: &str| q.get(key).map_or("", |v| v.trim());
    let cwd = rc.cwd.as_ref().map_or_else(|| root.to_owned(), |c| join(root, &c.0.to_string_lossy()));
    let mut out = base(rc, "delve", &cwd);
    match get("goKind") {
        "remote" => {
            if get("port").parse::<u16>().is_err() {
                return Some(Err(format!("\"{}\" has no valid port of the Delve server.", rc.name)));
            }
            out.request = "attach".into();
            let address = crate::runtypes::go_remote_address(q);
            out.extra_json = Some(json!({ "mode": "remote", "debugServer": address }).to_string());
        }
        "core" => {
            if get("binary").is_empty() || get("coreFile").is_empty() {
                return Some(Err(format!("\"{}\" needs the executable and its core dump.", rc.name)));
            }
            let program = join(&cwd, get("binary"));
            let core = join(&cwd, get("coreFile"));
            out.program = Some(program.clone());
            out.extra_json = Some(json!({ "mode": "core", "program": program, "coreFilePath": core }).to_string());
        }
        _ => return None,
    }
    Some(Ok(out))
}

/// An Attach to Node.js configuration: js-debug attaches to the inspector at its host and port, mapping the remote
/// directory to the local one, and with Reconnect attaches again when the process restarts (`node --watch`, nodemon).
fn node_attach(rc: &RunConfig, root: &str) -> Result<LaunchConfig, String> {
    let q = &rc.extras.params;
    let get = |key: &str| q.get(key).map_or("", |v| v.trim());
    let port = get("port");
    let port = if port.is_empty() { Ok(9229) } else { port.parse::<u16>() };
    let Ok(port) = port else {
        return Err(format!("\"{}\" has no valid port of the Node.js inspector.", rc.name));
    };
    let mut out = base(rc, "js-debug", root);
    out.request = "attach".into();
    let host = if get("host").is_empty() { "localhost" } else { get("host") };
    let mut extra = json!({
        "type": "pwa-node",
        "address": host,
        "port": port,
        "skipFiles": ["<node_internals>/**"],
        "localRoot": if get("localRoot").is_empty() { root.to_owned() } else { join(root, get("localRoot")) },
        "attachExistingChildren": true,
        "continueOnAttach": true,
    });
    if !get("remoteRoot").is_empty() {
        extra["remoteRoot"] = json!(get("remoteRoot"));
    }
    if get("reconnect") == "true" {
        extra["restart"] = json!(true);
    }
    out.extra_json = Some(extra.to_string());
    Ok(out)
}

/// A Remote Debug configuration attaches GDB or LLDB to the gdbserver or lldb-server at its target; a Core Dump one
/// opens its dump in LLDB with the executable that wrote it.
fn native_remote_or_core(rc: &RunConfig, adapter: &str, root: &str) -> Option<Result<LaunchConfig, String>> {
    let q = &rc.extras.params;
    let get = |key: &str| q.get(key).map_or("", |v| v.trim());
    let cwd = rc.cwd.as_ref().map_or_else(|| root.to_owned(), |c| join(root, &c.0.to_string_lossy()));
    let mut out = base(rc, adapter, &cwd);
    out.request = "attach".into();
    let program = join(&cwd, get("program"));
    out.program = Some(program.clone());
    let extra = match rc.kind.as_str() {
        "remote-debug" => {
            let target = get("target");
            let address = target.rsplit_once(':').and_then(|(host, port)| Some((host, port.parse::<u16>().ok()?)));
            let Some((host, port)) = address.filter(|_| !get("program").is_empty()) else {
                return Some(Err(format!("\"{}\" needs its target as host:port and its symbol file.", rc.name)));
            };
            match adapter {
                "gdb" => json!({ "program": program, "target": target }),
                _ => {
                    let host = if host.is_empty() { "localhost" } else { host };
                    let mut extra = json!({ "program": program, "gdb-remote-port": port, "gdb-remote-hostname": host });
                    let mappings = crate::runtypes::path_mappings(get("pathMappings"));
                    if !mappings.is_empty() {
                        extra["sourceMap"] = json!(mappings.iter().map(|(r, l)| [r, l]).collect::<Vec<_>>());
                    }
                    extra
                }
            }
        }
        "core-dump" => {
            if get("program").is_empty() || get("coreFile").is_empty() {
                return Some(Err(format!("\"{}\" needs the core dump and the executable that wrote it.", rc.name)));
            }
            if adapter != "lldb-dap" {
                return Some(Err("GDB's debug adapter cannot open a core dump: debug it with lldb-dap.".into()));
            }
            json!({ "program": program, "coreFile": join(&cwd, get("coreFile")) })
        }
        _ => return None,
    };
    out.extra_json = Some(extra.to_string());
    Some(Ok(out))
}

/// The launch configuration that debugs `rc`, or the message to show when it cannot be. `root` is the project root.
pub fn launch_config(rc: &RunConfig, root: &str) -> Result<LaunchConfig, String> {
    let Some(adapter) = rc.debug_adapter.as_deref() else {
        return Err(format!(
            "\"{}\" has no debugger. Debugging is not supported yet for this kind of configuration.",
            rc.name
        ));
    };
    if let Some(reason) = unsupported_reason(rc, adapter) {
        return Err(reason);
    }
    if adapter == "delve"
        && let Some(launch) = go_remote_or_core(rc, root)
    {
        return launch;
    }
    if matches!(adapter, "gdb" | "lldb-dap" | "codelldb")
        && let Some(launch) = native_remote_or_core(rc, adapter, root)
    {
        return launch;
    }
    if rc.kind == "node-attach" {
        return node_attach(rc, root);
    }
    let plain;
    let rc = if adapter == "delve" && rc.extras.params.contains_key("goKind") {
        plain = go_form_plain(rc, root);
        &plain
    } else {
        rc
    };
    let cwd = rc.cwd.as_ref().map_or_else(|| root.to_owned(), |c| join(root, &c.0.to_string_lossy()));
    Ok(match adapter {
        "codelldb" | "lldb-dap" if crate::swifttest::is_test_run(rc) => crate::swift::test_launch(rc, &cwd, adapter)?,
        "codelldb" | "lldb-dap" | "gdb" if rc.kind == "cargo" => cargo_launch(rc, &cwd, adapter),
        "codelldb" | "lldb-dap" | "gdb" => native_launch(rc, &cwd, adapter),
        "dart" if rc.kind == "flutter" => {
            let mut out = base(rc, adapter, &cwd);
            let (attach, entry, extra) = crate::flutter::launch_args(rc);
            if attach {
                out.request = "attach".into();
            } else {
                out.program = Some(join(&cwd, &entry));
            }
            out.extra_json = Some(extra.to_string());
            out
        }
        "debugpy" => debugpy_launch(rc, &cwd),
        "js-debug" => js_debug_launch(rc, &cwd),
        "delve" => delve_launch(rc, &cwd),
        "rdbg" => rdbg_launch(rc, &cwd)?,
        "netcoredbg" if rc.extras.params.contains_key("targetPath") => {
            let mut out = base(rc, adapter, &cwd);
            out.program = rc.extras.params.get("targetPath").cloned();
            out.args = crate::runtypes::dotnet_program_args(&rc.extras.params);
            out
        }
        other if crate::run::has_template(other) => {
            return Err(format!("Debugging with {other} is not supported yet in this editor."));
        }
        // The adapter of a language definition, maybe a plugin's: the command and its arguments as they are.
        other => {
            let mut out = base(rc, other, &cwd);
            out.program = Some(resolve_command(&rc.command, &cwd));
            out.args = rc.args.clone();
            out
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_adapter_of_a_language_definition_gets_the_command_and_its_arguments() {
        let mut c = rc("shell", "tools/run", &["-v", "a b"], Some("acme-debug"));
        c.cwd = Some(std::path::PathBuf::from("app").into());
        let l = launch_config(&c, "/p").unwrap();
        assert_eq!((l.adapter.as_str(), l.request.as_str()), ("acme-debug", "launch"));
        assert_eq!(l.program.as_deref(), Some("/p/app/tools/run"));
        assert_eq!(l.args, ["-v", "a b"]);
        c.debug_adapter = Some("php-debug".into());
        assert!(launch_config(&c, "/p").is_err(), "a known adapter without support still says so");
    }

    fn rc(kind: &str, command: &str, args: &[&str], adapter: Option<&str>) -> RunConfig {
        RunConfig {
            id: "x".into(),
            name: "cfg".into(),
            kind: kind.into(),
            command: command.into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: None,
            env: Default::default(),
            detected: true,
            is_test: false,
            debug_adapter: adapter.map(str::to_owned),
            allow_parallel: false,
            extras: Default::default(),
        }
    }

    fn launch(rc: &RunConfig) -> LaunchConfig {
        launch_config(rc, "/p").unwrap()
    }

    fn extra(l: &LaunchConfig) -> Value {
        l.extra_json.as_deref().map_or(json!({}), |e| serde_json::from_str(e).unwrap())
    }

    fn cwd(l: &LaunchConfig) -> String {
        l.cwd.as_ref().unwrap().0.to_string_lossy().into_owned()
    }

    #[test]
    fn attach_to_node_attaches_js_debug_to_the_inspector_and_reconnects_when_asked() {
        let ty = crate::runtypes::type_for("node-attach").unwrap();
        let mut q = ty.new_params();
        let make = |q: &crate::runtypes::Params| ty.apply(rc("node-attach", "node", &[], None), q.clone());
        let c = make(&q);
        assert_eq!(c.debug_adapter.as_deref(), Some("js-debug"));
        let l = launch(&c);
        assert_eq!((l.adapter.as_str(), l.request.as_str(), l.program.as_deref()), ("js-debug", "attach", None));
        let e = extra(&l);
        assert_eq!(
            (e["type"].as_str(), e["address"].as_str(), e["port"].as_u64()),
            (Some("pwa-node"), Some("localhost"), Some(9229))
        );
        assert_eq!(e["localRoot"], json!("/p"));
        assert!(e.get("restart").is_none() && e.get("remoteRoot").is_none());

        q.insert("host".into(), "10.0.0.2".into());
        q.insert("port".into(), "9330".into());
        q.insert("localRoot".into(), "server".into());
        q.insert("remoteRoot".into(), "/srv/app".into());
        q.insert("reconnect".into(), "true".into());
        let e = extra(&launch(&make(&q)));
        assert_eq!((e["address"].as_str(), e["port"].as_u64()), (Some("10.0.0.2"), Some(9330)));
        assert_eq!((e["localRoot"].as_str(), e["remoteRoot"].as_str()), (Some("/p/server"), Some("/srv/app")));
        assert_eq!(e["restart"], json!(true));

        q.insert("port".into(), "inspector".into());
        assert!(launch_config(&make(&q), "/p").unwrap_err().contains("no valid port"));
    }

    #[test]
    fn rdbg_runs_the_configurations_command_and_arguments() {
        let mut c = rc("rspec", "bundle", &["exec", "rspec", "spec/a_spec.rb:3"], Some("rdbg"));
        c.env.insert("OPENIDEA_FAIL".into(), "1".into());
        let l = launch(&c);
        assert_eq!((l.adapter.as_str(), l.request.as_str()), ("rdbg", "launch"));
        assert_eq!(
            (l.program.as_deref(), l.args.as_slice()),
            (Some("bundle"), &["exec", "rspec", "spec/a_spec.rb:3"].map(String::from)[..])
        );
        assert_eq!(l.env.get("OPENIDEA_FAIL").map(String::as_str), Some("1"));
        assert_eq!(cwd(&l), "/p");
        let script = launch(&rc("ruby", "bin/shelf", &[], Some("rdbg")));
        assert_eq!(script.program.as_deref(), Some("/p/bin/shelf"));
    }

    #[test]
    fn rdbg_loads_rake_tests_in_its_own_process() {
        let one = rc(
            "rake",
            "bundle",
            &["exec", "rake", "test", "TEST=test/a_test.rb", "TESTOPTS=--name=A#test_x -v"],
            Some("rdbg"),
        );
        let l = launch(&one);
        let loader = ruby_test_loader().unwrap();
        assert_eq!(l.program.as_deref(), Some("bundle"));
        assert_eq!(l.args[..3], ["exec", "ruby", loader.as_str()]);
        assert_eq!(l.args[3..], ["test", "TEST=test/a_test.rb", "TESTOPTS=--name=A#test_x -v"]);
        let all = launch(&rc("rake", "rake", &["test"], Some("rdbg")));
        assert_eq!(all.program.as_deref(), Some("ruby"));
        assert_eq!(all.args, [loader.as_str(), "test"]);
        let other = launch(&rc("rake", "bundle", &["exec", "rake", "report"], Some("rdbg")));
        assert_eq!(other.args, ["exec", "rake", "report"]);
    }

    /// A Windows `.bat` shim (`bundle.bat`) cuts an argument at its first line break: the loader goes as a file.
    #[test]
    fn rdbg_rake_tests_pass_the_loader_as_a_file_without_line_breaks() {
        let l = launch(&rc("rake", "bundle", &["exec", "rake", "test", "TEST=test/a_test.rb"], Some("rdbg")));
        assert!(l.args.iter().all(|a| !a.contains(['\n', '\r'])), "{:?}", l.args);
        assert_eq!(std::fs::read_to_string(&l.args[2]).unwrap(), RUBY_TEST_LOADER);
    }

    /// Launches on a machine without the loader (a new cache folder) write it at once.
    #[test]
    fn the_rake_test_loader_is_written_by_launches_at_once_into_a_new_cache_folder() {
        let cache = tempfile::tempdir().unwrap();
        let dir = cache.path().join("openidea").join("ruby");
        let start = std::sync::Barrier::new(16);
        let written: Vec<_> = std::thread::scope(|scope| {
            let writers: Vec<_> = (0..16)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        write_ruby_test_loader(&dir)
                    })
                })
                .collect();
            writers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        for file in written {
            assert_eq!(std::fs::read_to_string(file.unwrap()).unwrap(), RUBY_TEST_LOADER);
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file left");
    }

    /// The names a Rake run passes through its shell reach the debugged Ruby as the run's Ruby gets them: quoted
    /// `TESTOPTS` stay one argument, a file name stays data, and the launcher's Ruby stays the one used.
    #[test]
    fn rdbg_rake_tests_keep_quoted_options_file_names_and_the_launchers_ruby() {
        let quoted = rc("rake", "rake", &["test", "TESTOPTS=--name='Cart spec#test_total' -v"], Some("rdbg"));
        let l = launch(&quoted);
        assert_eq!(l.args[l.args.len() - 2..], ["test", "TESTOPTS=--name='Cart spec#test_total' -v"]);
        let odd = rc("rake", "rake", &["test", "TEST=test/#{season}_test.rb"], Some("rdbg"));
        let l = launch(&odd);
        assert_eq!(l.args, [ruby_test_loader().unwrap().as_str(), "test", "TEST=test/#{season}_test.rb"]);
        let pinned = rc("rake", "/opt/rubies/3.3/bin/rake", &["test", "TEST=test/a_test.rb"], Some("rdbg"));
        assert_eq!(launch(&pinned).program.as_deref(), Some("/opt/rubies/3.3/bin/ruby"));
        let bundle = rc("rake", "/opt/rubies/3.3/bin/bundle", &["exec", "rake", "test"], Some("rdbg"));
        assert_eq!(launch(&bundle).program.as_deref(), Some("/opt/rubies/3.3/bin/bundle"));
        assert_eq!(sibling(r"C:\Ruby33\bin\rake.exe", "ruby"), r"C:\Ruby33\bin\ruby.exe");
    }

    #[test]
    fn rdbg_runs_rspecs_rake_task_in_process_and_refuses_other_test_tasks() {
        let spec = rc(
            "rake",
            "bundle",
            &["exec", "rake", "spec", "SPEC=spec/a_spec.rb", "SPEC_OPTS=-e 'it works'"],
            Some("rdbg"),
        );
        let l = launch(&spec);
        assert_eq!(l.program.as_deref(), Some("bundle"));
        assert_eq!(l.args, ["exec", "rspec", "-e", "it works", "spec/a_spec.rb"]);
        let models = rc("rake", "bundle", &["exec", "rake", "test:models"], Some("rdbg"));
        let reason = unsupported_reason(&models, "rdbg").unwrap();
        assert!(reason.contains("`test:models`"), "{reason}");
        assert!(unsupported_reason(&spec, "rdbg").is_none());
    }

    #[test]
    fn a_swift_package_product_is_debugged_not_the_swift_driver() {
        let mut config = rc(
            "swiftpm",
            "swift",
            &["run", "-c", "release", "--skip-build", "Checkout", "100", "250"],
            Some("lldb-dap"),
        );
        config.extras.params.insert("product".into(), "Checkout".into());
        config.env.insert("TALLY".into(), "1".into());
        let l = launch(&config);
        assert_eq!(l.program.as_deref(), Some("/p/Checkout"));
        assert_eq!(l.args, ["100", "250"]);
        assert_eq!(
            extra(&l),
            json!({ "env": ["TALLY=1"], "swiftpm": { "product": "Checkout", "buildArgs": ["-c", "release"] } })
        );
        config.extras.params.insert("program".into(), ".build/debug/Checkout".into());
        assert_eq!(launch(&config).program.as_deref(), Some("/p/.build/debug/Checkout"));
        config.debug_adapter = Some("codelldb".into());
        assert_eq!(extra(&launch(&config))["swiftpm"]["product"], "Checkout");
        // A product named like the subcommand.
        let mut named_run = rc("swiftpm", "swift", &["run", "--skip-build", "run", "x"], Some("lldb-dap"));
        named_run.extras.params.insert("product".into(), "run".into());
        let l = launch(&named_run);
        assert_eq!((l.program.as_deref(), l.args.as_slice()), (Some("/p/run"), &["x".to_owned()][..]));
        let mut release = rc("swiftpm", "swift", &["run", "-c", "release", "release"], Some("lldb-dap"));
        release.extras.params.insert("product".into(), "release".into());
        assert_eq!(extra(&launch(&release))["swiftpm"]["buildArgs"], json!(["-c", "release"]));
        // Not a product run: the command itself, as before.
        let plain = launch(&rc("swiftpm", "swift", &["package", "resolve"], Some("lldb-dap")));
        assert_eq!((plain.program.as_deref(), extra(&plain).get("swiftpm")), (Some("swift"), None));
    }

    #[test]
    fn no_adapter_or_an_unknown_one_says_not_supported() {
        assert!(launch_config(&rc("shell", "true", &[], None), "/p").unwrap_err().contains("no debugger"));
        let e = launch_config(&rc("php", "php", &[], Some("php-debug")), "/p").unwrap_err();
        assert!(e.contains("php-debug") && e.contains("not supported yet"), "{e}");
    }

    #[test]
    fn cargo_run_builds_through_the_adapters_cargo_integration() {
        let l =
            launch(&rc("cargo", "cargo", &["run", "-p", "app", "--bin", "app", "--", "--port", "1"], Some("codelldb")));
        assert_eq!((l.adapter.as_str(), l.program.as_deref(), cwd(&l).as_str()), ("codelldb", None, "/p"));
        assert_eq!(l.args, ["--port", "1"]);
        assert_eq!(
            extra(&l),
            json!({
                "cargo": { "args": ["build", "-p", "app", "--bin", "app"], "filter": { "name": "app", "kind": "bin" } },
                "sourceLanguages": ["rust"],
            })
        );
    }

    #[test]
    fn raw_rust_values_turn_the_formatters_off_after_the_launch() {
        let mut l = launch(&rc("cargo", "cargo", &["run"], Some("codelldb")));
        super::raw_rust_values(&mut l);
        assert_eq!(extra(&l)["postRunCommands"], json!(["type category disable Rust"]));
        assert_eq!(extra(&l)["sourceLanguages"], json!(["rust"]));
        let mut l = launch(&rc("cargo", "cargo", &["run"], Some("lldb-dap")));
        l.extra_json = Some(json!({ "postRunCommands": ["bt"] }).to_string());
        super::raw_rust_values(&mut l);
        assert_eq!(extra(&l)["postRunCommands"], json!(["bt", "type category disable Rust"]));
    }

    #[test]
    fn cargo_under_lldb_dap_passes_the_environment_as_strings() {
        let mut config = rc("cargo", "cargo", &["run"], Some("lldb-dap"));
        config.env.insert("RUST_LOG".into(), "debug".into());
        assert_eq!(
            extra(&launch(&config)),
            json!({ "cargo": { "args": ["build"], "filter": { "kind": "bin" } }, "env": ["RUST_LOG=debug"] })
        );
    }

    #[test]
    fn cargo_test_builds_test_binaries_without_running() {
        let l = launch(&rc("cargo", "cargo", &["test", "--workspace"], Some("codelldb")));
        assert_eq!(extra(&l)["cargo"], json!({ "args": ["test", "--no-run", "--workspace"] }));
        let l = launch(&rc("cargo", "cargo", &["run", "--example", "demo"], Some("codelldb")));
        assert_eq!(extra(&l)["cargo"]["filter"], json!({ "name": "demo", "kind": "example" }));
        let l = launch(&rc("cargo", "cargo", &["nextest", "run", "--", "tests::a", "--exact"], Some("codelldb")));
        assert_eq!(
            (extra(&l)["cargo"].clone(), l.args),
            (json!({ "args": ["test", "--no-run"] }), vec!["tests::a".to_owned(), "--exact".to_owned()])
        );
        let l = launch(&rc("cargo", "cargo", &["+nightly", "run", "--features", "x"], Some("codelldb")));
        assert_eq!(extra(&l)["cargo"]["args"], json!(["+nightly", "build", "--features", "x"]));
    }

    #[test]
    fn nextest_only_flags_are_not_passed_to_cargo() {
        let args =
            ["nextest", "run", "--profile", "ci", "-E", "test(foo)", "-p", "app", "--no-fail-fast", "--release", "foo"];
        let l = launch(&rc("cargo", "cargo", &args, Some("codelldb")));
        assert_eq!(extra(&l)["cargo"], json!({ "args": ["test", "--no-run", "-p", "app", "--release"] }));
        assert_eq!(l.args, ["foo"]);
    }

    #[test]
    fn nextest_boolean_flags_keep_the_filter_and_cargo_profile_maps_to_profile() {
        let l = launch(&rc(
            "cargo",
            "cargo",
            &["nextest", "run", "-v", "--ignore-rust-version", "my_test"],
            Some("codelldb"),
        ));
        assert_eq!(
            (extra(&l)["cargo"].clone(), l.args),
            (json!({ "args": ["test", "--no-run", "--ignore-rust-version"] }), vec!["my_test".to_owned()])
        );
        let args = ["nextest", "run", "--cargo-profile", "fast", "--target-dir", "out", "--cargo-profile=x"];
        let l = launch(&rc("cargo", "cargo", &args, Some("codelldb")));
        assert_eq!(
            extra(&l)["cargo"]["args"],
            json!(["test", "--no-run", "--profile", "fast", "--target-dir", "out", "--profile", "x"])
        );
    }

    #[test]
    fn a_benchmark_is_debugged_unoptimised_with_the_harness_in_bench_mode() {
        let args = ["bench", "--bench", "fib", "--", "small/fib 5", "--exact"];
        let l = launch(&rc("cargo", "cargo", &args, Some("codelldb")));
        assert_eq!(
            extra(&l)["cargo"],
            json!({
                "args": ["bench", "--no-run", "--profile", "dev", "--bench", "fib"],
                "filter": { "name": "fib", "kind": "bench" },
            })
        );
        assert_eq!(l.args, ["--bench", "small/fib 5", "--exact"]);
        let l = launch(&rc("cargo", "cargo", &["bench", "--release", "--", "tests::b", "--exact"], Some("lldb-dap")));
        assert_eq!(extra(&l)["cargo"]["args"], json!(["bench", "--no-run", "--release"]));
        assert_eq!(extra(&l)["cargo"]["filter"], json!({ "kind": "lib" }));
    }

    #[test]
    fn a_benchmark_of_a_binary_or_an_equals_form_target_keeps_its_kind() {
        let filter =
            |args: &[&str]| extra(&launch(&rc("cargo", "cargo", args, Some("codelldb"))))["cargo"]["filter"].clone();
        assert_eq!(filter(&["bench", "--bin", "worker"]), json!({ "name": "worker", "kind": "bin" }));
        assert_eq!(filter(&["bench", "--bench=fib"]), json!({ "name": "fib", "kind": "bench" }));
        assert_eq!(filter(&["bench", "--test=api"]), json!({ "name": "api", "kind": "test" }));
        assert_eq!(filter(&["bench", "--lib"]), json!({ "kind": "lib" }));
    }

    #[test]
    fn native_programs_get_program_args_cwd_and_env() {
        let mut config = rc("shell", "./build/app", &["-v"], Some("codelldb"));
        config.cwd = Some(std::path::PathBuf::from("c").into());
        config.env.insert("K".into(), "v".into());
        let l = launch(&config);
        assert_eq!((l.program.as_deref(), cwd(&l).as_str()), (Some("/p/c/build/app"), "/p/c"));
        assert_eq!((l.args.as_slice(), l.env.get("K").map(String::as_str)), (&["-v".to_owned()][..], Some("v")));
        assert!(l.extra_json.is_none());
        config.debug_adapter = Some("lldb-dap".into());
        assert_eq!(extra(&launch(&config)), json!({ "env": ["K=v"] }));
    }

    #[test]
    fn a_cmake_target_passes_its_toolchains_debugger_and_maps_a_symlinked_source_root() {
        let mut config = rc("cmake-application", "/p/build/app", &[], Some("lldb-dap"));
        let params = &mut config.extras.params;
        params.insert("debugger".into(), "/opt/gcc/bin/gdb".into());
        params.insert("cmakeSourceRoot".into(), "/home/me/link".into());
        params.insert("cmakeCanonicalSourceRoot".into(), "/data/src".into());
        assert_eq!(
            extra(&launch(&config)),
            json!({ "env": [], "__adapterCommand": "/opt/gcc/bin/gdb", "sourceMap": [["/home/me/link", "/data/src"]] })
        );
        config.extras.params.insert("cmakeToolchain".into(), "Ubuntu".into());
        assert_eq!(extra(&launch(&config))["__cmakeToolchain"], "Ubuntu");
        config.extras.params.remove("cmakeToolchain");
        // The same root, or no profile debugger: nothing is added.
        let params = &mut config.extras.params;
        params.insert("cmakeCanonicalSourceRoot".into(), "/home/me/link".into());
        params.insert("debugger".into(), String::new());
        assert_eq!(extra(&launch(&config)), json!({ "env": [] }));
    }

    #[test]
    fn debugpy_runs_a_script_a_module_or_a_console_script() {
        let script = launch(&rc("python", ".venv/bin/python", &["manage.py", "runserver"], Some("debugpy")));
        assert_eq!(
            (script.program.as_deref(), script.args.as_slice()),
            (Some("/p/manage.py"), &["runserver".to_owned()][..])
        );
        let e = extra(&script);
        assert_eq!(
            (&e["python"], &e["django"], &e["console"]),
            (&json!("/p/.venv/bin/python"), &json!(true), &json!("integratedTerminal"))
        );

        let module = launch(&rc("python", "python3", &["-m", "app", "-v"], Some("debugpy")));
        assert_eq!((module.program.as_deref(), module.args.as_slice()), (None, &["-v".to_owned()][..]));
        assert_eq!((&extra(&module)["module"], &extra(&module)["python"]), (&json!("app"), &json!("python3")));

        let pytest = launch(&rc("pytest", ".venv/bin/pytest", &["-x"], Some("debugpy")));
        let python = if cfg!(windows) { "/p/.venv/bin/python.exe" } else { "/p/.venv/bin/python" };
        assert_eq!((&extra(&pytest)["module"], &extra(&pytest)["python"]), (&json!("pytest"), &json!(python)));
        assert_eq!(pytest.args, ["-x"]);

        let global = launch(&rc("pytest", "pytest", &[], Some("debugpy")));
        assert_eq!(extra(&global)["python"], json!(system_python()));
    }

    #[test]
    fn debugpy_passes_interpreter_options_and_inline_code_apart_from_the_script() {
        let options = launch(&rc("python", "python3", &["-X", "dev", "-u", "app.py", "-v"], Some("debugpy")));
        assert_eq!((options.program.as_deref(), options.args.as_slice()), (Some("/p/app.py"), &["-v".to_owned()][..]));
        assert_eq!(extra(&options)["pythonArgs"], json!(["-X", "dev", "-u"]));

        let inline = launch(&rc("python", "python3", &["-c", "import app; app.main()", "x"], Some("debugpy")));
        assert_eq!((inline.program.as_deref(), inline.args.as_slice()), (None, &["x".to_owned()][..]));
        assert_eq!(extra(&inline)["code"], json!("import app; app.main()"));

        let module = launch(&rc("python", "python3", &["-u", "-m", "app", "-v"], Some("debugpy")));
        assert_eq!((&extra(&module)["module"], &extra(&module)["pythonArgs"]), (&json!("app"), &json!(["-u"])));
    }

    #[test]
    fn debugpy_runs_through_a_project_manager() {
        let debug = |command: &str, args: &[&str]| launch(&rc("python", command, args, Some("debugpy")));
        let script = debug("uv", &["run", "python", "main.py", "-v"]);
        assert_eq!((script.program.as_deref(), script.args.as_slice()), (Some("/p/main.py"), &["-v".to_owned()][..]));
        assert_eq!(extra(&script)["python"], json!(["uv", "run", "python"]));
        assert_eq!(extra(&script)["debugLauncherPython"], json!(system_python()));
        assert!(extra(&script).get("module").is_none());

        let tool = debug("uv", &["run", "pytest", "-x"]);
        assert_eq!(
            (&extra(&tool)["module"], &extra(&tool)["python"]),
            (&json!("pytest"), &json!(["uv", "run", "python"]))
        );
        assert_eq!(tool.args, ["-x"]);

        let admin = debug("uv", &["run", "django-admin", "runserver"]);
        assert_eq!((&extra(&admin)["module"], &extra(&admin)["django"]), (&json!("django"), &json!(true)));

        let options = debug("uv", &["run", "--with", "rich", "--no-sync", "main.py", "-v"]);
        assert_eq!(options.program.as_deref(), Some("/p/main.py"));
        assert_eq!(extra(&options)["python"], json!(["uv", "run", "--with", "rich", "--no-sync", "python"]));

        let module = debug("uv", &["run", "--project", "member", "--module", "app", "x"]);
        assert_eq!((&extra(&module)["module"], module.args.as_slice()), (&json!("app"), &["x".to_owned()][..]));
        assert_eq!(extra(&module)["python"], json!(["uv", "run", "--project", "member", "python"]));
    }

    #[test]
    fn jest_and_vitest_debug_their_tests_in_one_process() {
        let args = |c: &RunConfig| extra(&launch(c))["runtimeArgs"].clone();
        let mut jest = rc("node", "/p/node_modules/.bin/jest", &["test/a.test.js", "-t", "^a$"], Some("js-debug"));
        jest.extras.test_runner = Some("jest".into());
        assert_eq!(args(&jest), json!(["test/a.test.js", "-t", "^a$", "--runInBand"]));
        jest.args.push("-i".into());
        assert_eq!(args(&jest), json!(["test/a.test.js", "-t", "^a$", "-i"]), "already in band");
        let vitest = rc("node", "npx", &["vitest", "run", "a.test.ts"], Some("js-debug"));
        assert_eq!(args(&vitest), json!(["vitest", "run", "a.test.ts", "--no-file-parallelism"]));
        let script = rc("npm", "npm", &["run", "test"], Some("js-debug"));
        assert_eq!(args(&script), json!(["run", "test"]), "a script's own command line is left alone");
    }

    #[test]
    fn js_debug_runs_node_scripts_directly_and_everything_else_through_the_runtime() {
        let mut npm = rc("npm", "pnpm", &["run", "dev"], Some("js-debug"));
        npm.cwd = Some(std::path::PathBuf::from("web").into());
        let l = launch(&npm);
        assert_eq!((cwd(&l).as_str(), l.program.as_deref()), ("/p/web", None));
        let e = extra(&l);
        assert_eq!(
            (&e["type"], &e["runtimeExecutable"], &e["runtimeArgs"]),
            (&json!("pwa-node"), &json!("pnpm"), &json!(["run", "dev"]))
        );

        let node = launch(&rc("shell", "node", &["server.js", "--x"], Some("js-debug")));
        assert_eq!((node.program.as_deref(), node.args.as_slice()), (Some("/p/server.js"), &["--x".to_owned()][..]));
        assert!(extra(&node).get("runtimeExecutable").is_none());

        let located = launch(&rc("shell", "/opt/node22/bin/node", &["a.ts"], Some("js-debug")));
        assert_eq!(
            (located.program.as_deref(), &extra(&located)["runtimeExecutable"]),
            (Some("/p/a.ts"), &json!("/opt/node22/bin/node"))
        );

        let flag = launch(&rc("node", "/bin/node", &["--experimental-strip-types", "a.ts"], Some("js-debug")));
        assert_eq!(
            (flag.program.as_deref(), &extra(&flag)["runtimeArgs"]),
            (None, &json!(["--experimental-strip-types", "a.ts"]))
        );
    }

    #[test]
    fn js_debug_finds_the_source_maps_where_tsc_writes_the_program() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().replace('\\', "/");
        std::fs::create_dir_all(dir.path().join("pkg/src")).unwrap();
        std::fs::write(
            dir.path().join("pkg/tsconfig.json"),
            "{\"compilerOptions\": {\"outDir\": \"../build/pkg\", // out\n}}",
        )
        .unwrap();
        let mut node = rc("node", "node", &["../build/pkg/index.js"], Some("js-debug"));
        node.cwd = Some(dir.path().join("pkg").into());
        // The program is outside the working directory and the project folder: js-debug's default misses it.
        let e = extra(&launch_config(&node, &root).unwrap());
        assert_eq!(e["sourceMaps"], json!(true));
        assert_eq!(e["outFiles"], json!([format!("{root}/build/pkg/**/*.(m|c|)js"), "!**/node_modules/**"]));
        let mut flagged = rc("node", "node", &["--enable-source-maps", "../build/pkg/index.js"], Some("js-debug"));
        flagged.cwd = node.cwd.clone();
        assert_eq!(extra(&launch_config(&flagged, &root).unwrap())["outFiles"], e["outFiles"]);
        // A .ts file runs as itself (type stripping, tsx): js-debug's defaults are right.
        let mut ts = rc("node", "node", &["src/index.ts"], Some("js-debug"));
        ts.cwd = node.cwd.clone();
        assert!(extra(&launch_config(&ts, &root).unwrap()).get("outFiles").is_none());
    }

    #[test]
    fn deno_and_bun_cannot_be_debugged_with_a_reason() {
        let bun = launch_config(&rc("bun", "/bin/bun", &["run", "a.ts"], Some("js-debug")), "/p").unwrap_err();
        assert!(bun.contains("WebKit"), "{bun}");
        let deno = launch_config(&rc("deno", "deno", &["task", "dev"], Some("js-debug")), "/p").unwrap_err();
        assert!(deno.contains("not supported yet"), "{deno}");
        assert!(launch_config(&rc("npm", "bun", &["run", "dev"], Some("js-debug")), "/p").is_ok());
        let java = launch_config(&rc("gradle", "./gradlew", &["build"], Some("java-debug")), "/p").unwrap_err();
        assert!(java.contains("not supported yet"), "{java}");
    }

    #[test]
    fn delve_debugs_run_and_test() {
        let run = launch(&rc("go", "go", &["run", "."], Some("delve")));
        assert_eq!(run.program.as_deref(), Some("/p"));
        let e = extra(&run);
        assert_eq!(
            (&e["mode"], &e["__goTargets"], &e["__goExecutable"], &e["__goToolArgs"], &e["__goUseTags"]),
            (&json!("debug"), &json!(["."]), &json!("go"), &json!([]), &json!(true))
        );
        assert_eq!(
            launch(&rc("go", "go", &["run", "./cmd/api"], Some("delve"))).program.as_deref(),
            Some("/p/cmd/api")
        );

        let test = launch(&rc("go", "go", &["test", "./..."], Some("delve")));
        assert_eq!(
            (&extra(&test)["mode"], &extra(&test)["__goTargets"], test.program.as_deref()),
            (&json!("test"), &json!(["./..."]), Some("/p/..."))
        );

        let one = launch(&rc("go", "go", &["test", "./calc", "-run", "^TestSub$/^zero_case$"], Some("delve")));
        assert_eq!(
            (one.program.as_deref(), one.args.as_slice()),
            (Some("/p/calc"), &["-test.run".to_owned(), "^TestSub$/^zero_case$".to_owned()][..])
        );
        let eq = launch(&rc("go", "go", &["test", "-run=^TestA$", "."], Some("delve")));
        assert_eq!(
            (eq.program.as_deref(), eq.args.as_slice()),
            (Some("/p"), &["-test.run".to_owned(), "^TestA$".to_owned()][..])
        );

        let flags = launch(&rc("go", "go", &["run", "-race", "-tags", "a b", "main.go", "--", "x"], Some("delve")));
        assert_eq!(
            (flags.args.as_slice(), &extra(&flags)["__goToolArgs"]),
            (&["x".to_owned()][..], &json!(["-race", "-tags", "a b"]))
        );
        assert_eq!(extra(&flags)["buildFlags"], json!("-race -tags 'a b'"));
    }

    #[test]
    fn delve_debugs_a_go_form_configuration_with_its_tags_env_and_program_arguments() {
        let mut build = rc("go", "go", &["build", "-tags=extra", "."], Some("delve"));
        build.env.insert("X".into(), "1".into());
        build.extras.params = [
            ("goKind", "build"),
            ("scope", "package"),
            ("target", "."),
            ("module", "app"),
            ("programArgv", r#"["--port","1"]"#),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let l = launch(&build);
        assert_eq!((l.program.as_deref(), cwd(&l).as_str()), (Some("/p/app"), "/p/app"));
        assert_eq!(l.args, ["--port", "1"]);
        assert_eq!(l.env.get("X").map(String::as_str), Some("1"));
        assert_eq!((&extra(&l)["mode"], &extra(&l)["__goToolArgs"]), (&json!("debug"), &json!(["-tags=extra"])));

        let mut test = rc("go", "go", &["test", "-run", "^TestA$", "./calc"], Some("delve"));
        test.extras.params = [("goKind", "test"), ("scope", "directory"), ("target", "./calc")]
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect();
        let t = launch(&test);
        assert_eq!((t.program.as_deref(), &extra(&t)["mode"]), (Some("/p/calc"), &json!("test")));
        // A test file is debugged in its package, the tests of the other files skipped (`ide-sdk` `apply_to_debug`).
        let mut file = rc("go", "go", &["test", "-run", "^TestA$", "calc/calc_test.go"], Some("delve"));
        file.extras.params = [("goKind", "test"), ("scope", "file"), ("target", "calc/calc_test.go")]
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect();
        let f = launch_config(&file, "/p").unwrap();
        assert_eq!((&extra(&f)["mode"], &extra(&f)["__goTargets"]), (&json!("test"), &json!(["calc/calc_test.go"])));
        assert_eq!(f.args, ["-test.run", "^TestA$"]);

        let dashes =
            rc("go", "go", &["test", "--race", "--run", "^TestA$", "./calc", "--args", "--port"], Some("delve"));
        let d = launch(&dashes);
        assert_eq!((&extra(&d)["__goToolArgs"], &extra(&d)["__goTargets"]), (&json!(["-race"]), &json!(["./calc"])));
        assert_eq!(d.args, ["-test.run", "^TestA$", "--port"]);
    }

    #[test]
    fn delve_keeps_dash_led_run_program_arguments_the_working_directory_and_the_platform() {
        let mut run = rc("go", "go", &["run", "main.go", "-port", "8080"], Some("delve"));
        run.extras.params = [
            ("goKind", "run"),
            ("scope", "file"),
            ("target", "main.go"),
            ("module", "app"),
            ("workDir", "data"),
            ("goos", "linux"),
            ("goarch", "386"),
            ("programArgv", r#"["-port","8080"]"#),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let l = launch(&run);
        assert_eq!(l.args, ["-port", "8080"]);
        assert_eq!(extra(&l)["__goTargets"], json!(["main.go"]));
        assert_eq!(cwd(&l), "/p/app");
        assert_eq!(extra(&l)["cwd"], json!("/p/data"));
        assert_eq!(extra(&l)["__goBuildDir"], json!("/p/app"));
        assert_eq!(
            (l.env.get("GOOS").map(String::as_str), l.env.get("GOARCH").map(String::as_str)),
            (Some("linux"), Some("386"))
        );
    }

    #[test]
    fn a_go_remote_configuration_attaches_and_a_core_dump_one_opens_its_dump() {
        let ty = crate::runtypes::type_for("go").unwrap();
        let go = |params: &[(&str, &str)]| {
            let mut q = ty.new_params();
            q.extend(params.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
            ty.apply(rc("go", "go", &[], None), q)
        };
        let remote = go(&[("goKind", "remote"), ("host", "10.0.0.5"), ("port", "40000")]);
        assert_eq!(remote.command, "dlv");
        assert_eq!(remote.args, ["connect", "10.0.0.5:40000"]);
        assert_eq!(remote.debug_adapter.as_deref(), Some("delve"));
        let l = launch(&remote);
        assert_eq!((l.request.as_str(), l.program.as_deref()), ("attach", None));
        assert_eq!(extra(&l), json!({"mode": "remote", "debugServer": "10.0.0.5:40000"}));
        let no_port = go(&[("goKind", "remote"), ("port", "")]);
        assert!(launch_config(&no_port, "/p").unwrap_err().contains("port"));

        let core = go(&[("goKind", "core"), ("binary", "bin/app"), ("coreFile", "/tmp/core.1")]);
        assert_eq!(core.args, ["core", "bin/app", "/tmp/core.1"]);
        let l = launch(&core);
        assert_eq!((l.request.as_str(), l.program.as_deref()), ("launch", Some("/p/bin/app")));
        assert_eq!(extra(&l), json!({"mode": "core", "program": "/p/bin/app", "coreFilePath": "/tmp/core.1"}));
        let missing: Vec<&str> = ty.missing(&core.extras.params).iter().map(|f| f.key).collect();
        assert!(missing.is_empty(), "{missing:?}");
        let blank = go(&[("goKind", "core")]);
        let missing: Vec<&str> = ty.missing(&blank.extras.params).iter().map(|f| f.key).collect();
        assert_eq!(missing, ["binary", "coreFile"]);
    }

    #[test]
    fn remote_debug_attaches_to_its_server_and_a_core_dump_opens_in_lldb() {
        let remote = |debugger: &str, target: &str, mappings: &str| {
            let ty = crate::runtypes::type_for("remote-debug").unwrap();
            let mut q = ty.new_params();
            let pairs =
                [("debugger", debugger), ("target", target), ("program", "build/app"), ("pathMappings", mappings)];
            q.extend(pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
            ty.apply(rc("remote-debug", "", &[], None), q)
        };
        let gdb = remote("gdb", "10.0.0.5:2345", "");
        assert_eq!((gdb.command.as_str(), gdb.debug_adapter.as_deref()), ("gdb", Some("gdb")));
        assert_eq!(gdb.args, ["-batch", "-ex", "target remote 10.0.0.5:2345", "-ex", "continue", "build/app"]);
        let l = launch(&gdb);
        assert_eq!((l.request.as_str(), l.adapter.as_str()), ("attach", "gdb"));
        assert_eq!(extra(&l), json!({ "program": "/p/build/app", "target": "10.0.0.5:2345" }));
        let lldb = remote("lldb-dap", ":2345", "/src=/home/me/src");
        assert_eq!(lldb.command, "lldb");
        assert_eq!(
            extra(&launch(&lldb)),
            json!({
                "program": "/p/build/app",
                "gdb-remote-port": 2345,
                "gdb-remote-hostname": "localhost",
                "sourceMap": [["/src", "/home/me/src"]],
            })
        );
        assert!(launch_config(&remote("gdb", "nowhere", ""), "/p").unwrap_err().contains("host:port"));

        let ty = crate::runtypes::type_for("core-dump").unwrap();
        let mut q = ty.new_params();
        q.extend([("coreFile".to_owned(), "/tmp/core".to_owned()), ("program".to_owned(), "build/app".to_owned())]);
        let core = ty.apply(rc("core-dump", "", &[], None), q);
        assert_eq!(
            (core.command.as_str(), core.args.as_slice()),
            ("gdb", &["-batch", "-ex", "bt", "build/app", "/tmp/core"].map(String::from)[..])
        );
        let l = launch(&core);
        assert_eq!((l.request.as_str(), l.adapter.as_str()), ("attach", "lldb-dap"));
        assert_eq!(extra(&l), json!({ "program": "/p/build/app", "coreFile": "/tmp/core" }));
        let mut under_gdb = core.clone();
        under_gdb.debug_adapter = Some("gdb".into());
        assert!(launch_config(&under_gdb, "/p").unwrap_err().contains("lldb-dap"));
    }
}
