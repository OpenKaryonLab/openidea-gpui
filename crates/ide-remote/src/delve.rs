//! Debugging Go on a run target: the program starts under a Delve headless server (`dlv debug`,
//! `dlv test` or `dlv exec`) that waits on the debug port, and the IDE attaches to it as Go Remote
//! does, with the project folder mapped. Before Delve starts, the IDE prints [`GO_DEBUG_FOLDER`]
//! with the project folder there; Delve prints `API server listening at: …` itself.
//!
//! A target without `dlv` is not changed unless the run asks for it ([`INSTALL_PARAM`]): the start
//! script then prints [`DELVE_MISSING`] and ends with [`EXIT_DELVE_MISSING`], and the IDE asks first.

use ide_core::{IdeError, IdeResult};
use ide_run::RunConfig;

/// Start of the line printed before a Go program starts under Delve on a run target, followed by
/// the project folder there.
pub const GO_DEBUG_FOLDER: &str = "Starting Delve for the debugger, project folder ";

/// The module the IDE installs Delve from (`ide_tools`' registry).
pub const DELVE_MODULE: &str = "github.com/go-delve/delve/cmd/dlv@latest";

/// Set (to `true`) on a debug run the user allowed to install Delve on the target for this run.
pub const INSTALL_PARAM: &str = "targetDebugInstall";

/// The one line the start script prints when the target has no Delve and the run may not install it.
pub const DELVE_MISSING: &str = "OPENIDEA-DELVE-MISSING";

/// Exit status of the start script without Delve ([`DELVE_MISSING`]) and without Go.
pub const EXIT_DELVE_MISSING: u32 = 87;
pub const EXIT_NO_GO: u32 = 86;

/// Whether a debug run of `config` starts the program under Delve.
pub fn go_debug(config: &RunConfig) -> bool {
    config.debug_adapter.as_deref() == Some("delve")
}

/// Whether `config` may install Delve on the target for this run.
pub fn install(config: &RunConfig) -> bool {
    config.extras.params.get(INSTALL_PARAM).is_some_and(|v| v == "true")
}

/// Build flags that take a value as the next argument (`-tags x`); the others are switches. `-C`,
/// `-exec` and `-o` change what runs, which Delve can't express, so they are refused.
const BUILD_FLAGS_WITH_VALUE: &[&str] = &[
    "-asmflags",
    "-buildmode",
    "-compiler",
    "-coverpkg",
    "-covermode",
    "-gccgoflags",
    "-gcflags",
    "-installsuffix",
    "-ldflags",
    "-mod",
    "-modfile",
    "-overlay",
    "-p",
    "-pgo",
    "-pkgdir",
    "-tags",
    "-toolexec",
];
const BUILD_SWITCHES: &[&str] =
    &["-a", "-asan", "-buildvcs", "-cover", "-linkshared", "-msan", "-n", "-race", "-trimpath", "-v", "-work", "-x"];

/// `go test` flags passed to the test binary (`-run X` becomes `-test.run=X`).
const TEST_FLAGS_WITH_VALUE: &[&str] = &[
    "-bench",
    "-benchtime",
    "-blockprofile",
    "-count",
    "-coverprofile",
    "-cpu",
    "-cpuprofile",
    "-fuzz",
    "-fuzztime",
    "-list",
    "-memprofile",
    "-mutexprofile",
    "-outputdir",
    "-parallel",
    "-run",
    "-shuffle",
    "-skip",
    "-timeout",
    "-trace",
];
const TEST_SWITCHES: &[&str] = &["-artifacts", "-benchmem", "-failfast", "-fullpath", "-short", "-v"];

/// `-name` of `-name`, `--name` or `-name=value`.
fn flag_name(arg: &str) -> &str {
    let arg = if arg.starts_with("--") { &arg[1..] } else { arg };
    arg.split('=').next().unwrap_or(arg)
}

/// `value` as one field of Delve's `--build-flags`, which it splits at whitespace outside single
/// quotes (with no escapes).
fn quoted(value: &str) -> IdeResult<String> {
    if !value.is_empty() && !value.contains(char::is_whitespace) {
        return Ok(value.to_owned());
    }
    if value.contains('\'') {
        return Err(IdeError::invalid(format!(
            "the build flag `{value}` can't be passed to Delve: it has both spaces and single quotes"
        )));
    }
    Ok(format!("'{value}'"))
}

struct Split {
    /// Where the program's arguments start in the arguments given (at the `--` that leads them, if any).
    program_at: Option<usize>,
    build: Vec<String>,
    test: Vec<String>,
    targets: Vec<String>,
    program: Vec<String>,
}

/// The build flags, test flags, packages or files, and program arguments of `go run|test args`.
fn split(test: bool, args: &[String]) -> IdeResult<Split> {
    let mut out =
        Split { program_at: None, build: Vec::new(), test: Vec::new(), targets: Vec::new(), program: Vec::new() };
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        i += 1;
        if test && (arg == "-args" || arg == "--args") {
            out.program.extend(args[i..].iter().cloned());
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            let another_file = out.targets.iter().all(|t| t.ends_with(".go")) && arg.ends_with(".go");
            if test || out.targets.is_empty() || another_file {
                out.targets.push(arg.clone());
                continue;
            }
            // `go run main.go arg…`: the program's arguments start here.
            out.program_at = Some(i - 1);
            out.program.extend(args[i - 1..].iter().cloned());
            break;
        }
        if !test && !out.targets.is_empty() {
            // The first `--` after the target only leads the program's arguments (see [`mark_program`]).
            out.program_at = Some(i - 1);
            out.program.extend(args[i - usize::from(arg != "--")..].iter().cloned());
            break;
        }
        let name = flag_name(arg);
        let inline = arg.contains('=');
        if BUILD_FLAGS_WITH_VALUE.contains(&name) {
            out.build.push(arg.clone());
            if !inline {
                let value = args.get(i).ok_or_else(|| IdeError::invalid(format!("`{arg}` has no value")))?;
                out.build.push(value.clone());
                i += 1;
            }
        } else if BUILD_SWITCHES.contains(&name) && !(test && name == "-v") {
            out.build.push(arg.clone());
        } else if test && TEST_FLAGS_WITH_VALUE.contains(&name) {
            let value = match arg.split_once('=') {
                Some((_, value)) => value.to_owned(),
                None => {
                    let value = args.get(i).ok_or_else(|| IdeError::invalid(format!("`{arg}` has no value")))?;
                    i += 1;
                    value.clone()
                }
            };
            out.test.push(format!("-test.{}={value}", &name[1..]));
        } else if test && TEST_SWITCHES.contains(&name) {
            out.test.push(format!("-test.{}", arg.trim_start_matches('-')));
        } else {
            return Err(IdeError::invalid(format!(
                "`go {}` with `{arg}` can't be debugged on a run target",
                if test { "test" } else { "run" }
            )));
        }
    }
    Ok(out)
}

/// The `sh -c` script that starts Delve with its own arguments (`$@`): Delve from `PATH` or Go's
/// bin folder; without it, [`DELVE_MISSING`] and [`EXIT_DELVE_MISSING`], or with `install` a
/// `go install` first. `debug` and `test` build with Go, so a missing Go is reported first, and the
/// program is built into a private folder that goes away when Delve ends. Delve runs as a child, so
/// the script forwards `docker stop`'s signal (PID 1 ignores it otherwise) and keeps the program's
/// stdin, which a background job of a non-interactive shell would lose. Under a parent that is not PID 0 or 1 (an
/// SSH session) a watcher ends the script when that parent is gone, so a dropped connection leaves nothing.
fn start_script(install: bool) -> String {
    // The script's own variables are `_oi_…`, unset first: the program and `go` keep the environment they were given
    // (`t`, `p`, `d` …), and nothing inherited can name the folder removed at the end.
    let go = "command -v go >/dev/null 2>&1";
    let bin = "_oi_b=$(go env GOBIN); _oi_p=$(go env GOPATH); _oi_d=\"${_oi_b:-${_oi_p%%:*}/bin}/dlv\"";
    let missing = if install {
        format!(
            "{go} || {{ echo 'Go was not found on this target: it is needed to install Delve'; exit {EXIT_NO_GO}; }}; \
             echo 'Installing Delve for this run: go install {DELVE_MODULE}'; go install {DELVE_MODULE} || exit 1; {bin}; \
             [ -x \"$_oi_d\" ] || {{ echo \"Delve was installed but is not at $_oi_d\"; exit 1; }}"
        )
    } else {
        format!("echo {DELVE_MISSING}; exit {EXIT_DELVE_MISSING}")
    };
    format!(
        "unset _oi_b _oi_p _oi_d _oi_t _oi_m _oi_g _oi_c _oi_w _oi_pp _oi_s; \
         if [ \"$1\" != exec ] && ! {go}; then echo 'Go was not found on this target: Delve needs it to build the program'; exit {EXIT_NO_GO}; fi; \
         _oi_d=$(command -v dlv) || _oi_d=; \
         if [ -z \"$_oi_d\" ] && {go}; then {bin}; fi; \
         if [ ! -x \"$_oi_d\" ]; then {missing}; fi; \
         if [ \"$1\" != exec ]; then _oi_t=$(mktemp -d \"${{TMPDIR:-/tmp}}/openidea-dlv.XXXXXX\") || exit 1; _oi_m=$1; _oi_g=$2; shift 2; set -- \"$_oi_m\" \"$_oi_g\" \"--output=$_oi_t/dlv\" \"$@\"; fi; \
         (exec 3<&0) 2>/dev/null && exec 3<&0 || exec 3</dev/null; \
         \"$_oi_d\" \"$@\" <&3 & _oi_p=$!; trap 'kill $_oi_p 2>/dev/null' TERM INT HUP; \
         if [ \"${{PPID:-0}}\" -gt 1 ] && kill -0 $PPID 2>/dev/null; then _oi_pp=$PPID; _oi_s=$$; \
         ( while kill -0 $_oi_pp 2>/dev/null && kill -0 $_oi_s 2>/dev/null; do sleep 2; done; kill -0 $_oi_pp 2>/dev/null || kill $_oi_s 2>/dev/null ) </dev/null >/dev/null 2>&1 & _oi_w=$!; fi; \
         wait $_oi_p; _oi_c=$?; \
         while [ $_oi_c -gt 128 ] && kill -0 $_oi_p 2>/dev/null; do wait $_oi_p; _oi_c=$?; done; \
         [ -z \"$_oi_w\" ] || kill $_oi_w 2>/dev/null; [ -z \"$_oi_t\" ] || rm -rf \"$_oi_t\"; exit $_oi_c"
    )
}

/// The program name without its folder and `.exe`.
fn tool_name(program: &str) -> &str {
    program.rsplit(['/', '\\']).next().unwrap_or(program).trim_end_matches(".exe")
}

/// Puts a `--` before the program's arguments of a typed `go run`, so the one [`delve_command`] drops is this one
/// and a `--` the user typed reaches the program. It also keeps the arguments past the border Go flags are merged at.
pub fn mark_program(program: &str, args: &mut Vec<String>) {
    if tool_name(program) != "go" || args.first().map(String::as_str) != Some("run") {
        return;
    }
    if let Ok(Split { program_at: Some(at), .. }) = split(false, &args[1..]) {
        args.insert(at + 1, "--".into());
    }
}

/// `program args` (a Go command on a run target) under a Delve headless server waiting for the
/// debugger on `host:port`: `go run` as `dlv debug`, `go test` (one package) as `dlv test`, a built
/// program as `dlv exec`. Delve runs through `sh` ([`start_script`]); `install` lets it install Delve.
pub fn delve_command(program: &str, args: &[String], host: &str, port: u16, install: bool) -> IdeResult<Vec<String>> {
    let name = tool_name(program);
    let (mode, target, build, mut rest) = if name == "go" {
        let (test, args) = match args.split_first() {
            Some((op, args)) if op == "run" => (false, args),
            Some((op, args)) if op == "test" => (true, args),
            _ => {
                return Err(IdeError::invalid(
                    "only `go run` and `go test` can be debugged on a run target: set Command to go run or go test",
                ));
            }
        };
        let s = split(test, args)?;
        let target = match s.targets.as_slice() {
            [] => ".".to_owned(),
            [one] if !one.contains("...") && !(test && one.ends_with(".go")) => one.clone(),
            _ if test => {
                return Err(IdeError::invalid(
                    "Go debugging requires one package: select a package or test instead of several",
                ));
            }
            _ => {
                return Err(IdeError::invalid(
                    "Go debugging on a run target requires one package or one file: run the package instead of several files",
                ));
            }
        };
        let mut rest = s.test;
        rest.extend(s.program);
        (if test { "test" } else { "debug" }, target, s.build, rest)
    } else {
        ("exec", program.to_owned(), Vec::new(), args.to_vec())
    };
    let mut line = vec![
        "sh".to_owned(),
        "-c".to_owned(),
        start_script(install),
        "dlv".to_owned(),
        mode.to_owned(),
        target,
        "--headless".to_owned(),
        format!("--listen={host}:{port}"),
        // One client: Delve ends with the debug session, and the run with it.
        "--api-version=2".to_owned(),
    ];
    if !build.is_empty() {
        let flags = build.iter().map(|f| quoted(f)).collect::<IdeResult<Vec<_>>>()?;
        line.push(format!("--build-flags={}", flags.join(" ")));
    }
    if !rest.is_empty() {
        line.push("--".to_owned());
        line.append(&mut rest);
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delve(program: &str, args: &[&str]) -> IdeResult<Vec<String>> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        delve_command(program, &args, "0.0.0.0", 40000, false)
    }

    /// The Delve part of the line, after `sh -c <script> dlv`.
    fn dlv(line: &[String]) -> Vec<&str> {
        assert_eq!(&line[..2], ["sh", "-c"]);
        line[4..].iter().map(String::as_str).collect()
    }

    const SERVER: [&str; 3] = ["--headless", "--listen=0.0.0.0:40000", "--api-version=2"];

    #[test]
    fn go_run_debugs_the_package_with_its_build_flags_and_arguments() {
        let line = delve("go", &["run", "-tags", "integration", "-race", "./cmd/server", "--port", "8080"]).unwrap();
        let mut want = vec!["debug", "./cmd/server"];
        want.extend(SERVER);
        want.extend(["--build-flags=-tags integration -race", "--", "--port", "8080"]);
        assert_eq!(dlv(&line), want);
        let line = delve("/usr/local/go/bin/go", &["run", "."]).unwrap();
        assert_eq!(dlv(&line)[..2], ["debug", "."]);
        assert!(!line.iter().any(|a| a == "--"));
    }

    #[test]
    fn a_single_file_is_debugged_and_its_arguments_follow() {
        let line = delve("go", &["run", "main.go", "serve", "-v"]).unwrap();
        let d = dlv(&line);
        assert_eq!(d[..2], ["debug", "main.go"]);
        assert_eq!(d[d.len() - 3..], ["--", "serve", "-v"]);
        assert!(delve("go", &["run", "main.go", "util.go"]).unwrap_err().message.contains("one package or one file"));
        let line = delve("go", &["run", "-tags=a", ".", "--", "-tags", "x"]).unwrap();
        let d = dlv(&line);
        assert_eq!(d[d.len() - 3..], ["--", "-tags", "x"]);
        assert_eq!(d.iter().filter(|a| **a == "--").count(), 1, "the first `--` only leads the arguments");
        let line = delve("go", &["run", ".", "--", "--", "-x"]).unwrap();
        assert_eq!(dlv(&line)[dlv(&line).len() - 3..], ["--", "--", "-x"], "a typed `--` reaches the program");
        let line = delve("go", &["run", "main.go", "--", "x.go", "-tags", "prod"]).unwrap();
        assert_eq!(dlv(&line)[dlv(&line).len() - 4..], ["--", "x.go", "-tags", "prod"]);
        assert!(delve("go", &["test", "calc_test.go"]).unwrap_err().message.contains("one package"));
    }

    #[test]
    fn go_test_passes_test_flags_to_the_test_binary() {
        let line =
            delve("go", &["test", "-v", "-run", "^TestOrders$", "-count=1", "-tags=it", "./orders", "-args", "-x"])
                .unwrap();
        let mut want = vec!["test", "./orders"];
        want.extend(SERVER);
        want.extend(["--build-flags=-tags=it", "--", "-test.v", "-test.run=^TestOrders$", "-test.count=1", "-x"]);
        assert_eq!(dlv(&line), want);
        let line = delve("go", &["test", "-artifacts", "-outputdir=out", "-fullpath", "./orders"]).unwrap();
        assert!(dlv(&line).ends_with(&["-test.artifacts", "-test.outputdir=out", "-test.fullpath"]));
        assert!(delve("go", &["test", "./..."]).unwrap_err().message.contains("one package"));
        assert!(delve("go", &["test", "./a", "./b"]).unwrap_err().message.contains("one package"));
    }

    #[test]
    fn a_built_program_is_executed_under_delve() {
        let line = delve("/app/server", &["--port", "8080"]).unwrap();
        let mut want = vec!["exec", "/app/server"];
        want.extend(SERVER);
        want.extend(["--", "--port", "8080"]);
        assert_eq!(dlv(&line), want);
    }

    #[test]
    fn other_go_commands_and_unknown_flags_are_refused() {
        assert!(delve("go", &["build", "."]).unwrap_err().message.contains("go run"));
        assert!(delve("go", &["run", "-unknown", "."]).unwrap_err().message.contains("-unknown"));
    }

    #[test]
    fn build_flag_values_with_spaces_are_quoted() {
        let line = delve("go", &["run", "-ldflags", "-s -w -X main.v=1", "."]).unwrap();
        assert!(line.contains(&"--build-flags=-ldflags '-s -w -X main.v=1'".to_owned()), "{line:?}");
        assert!(delve("go", &["run", "-ldflags", "-X 'main.v=1 2'", "."]).unwrap_err().message.contains("quotes"));
    }

    #[test]
    fn delve_is_installed_only_when_the_run_asks_for_it() {
        let args = ["run".to_owned(), ".".to_owned()];
        let plain = delve_command("go", &args, "0.0.0.0", 40000, false).unwrap();
        assert!(!plain[2].contains("go install"), "{}", plain[2]);
        assert!(plain[2].contains(&format!("echo {DELVE_MISSING}; exit {EXIT_DELVE_MISSING}")), "{}", plain[2]);
        let allowed = delve_command("go", &args, "0.0.0.0", 40000, true).unwrap();
        assert!(allowed[2].contains("go install github.com/go-delve/delve/cmd/dlv@latest"), "{}", allowed[2]);
        assert!(!allowed[2].contains(DELVE_MISSING), "{}", allowed[2]);
        assert_eq!(plain[3..], allowed[3..]);
    }

    #[test]
    fn the_script_builds_in_a_private_folder_keeps_stdin_and_cleans_up() {
        let line = delve("go", &["run", "."]).unwrap();
        assert!(!line.iter().any(|a| a.starts_with("--output")), "{line:?}");
        let script = &line[2];
        for part in
            ["mktemp -d", "--output=$_oi_t/dlv", "exec 3<&0", "<&3 &", "rm -rf \"$_oi_t\"", "trap", "kill -0 $_oi_pp"]
        {
            assert!(script.contains(part), "{part}: {script}");
        }
        for name in ["t", "w", "d", "p", "m", "g", "c", "b", "s", "pp"] {
            let at = |i: usize| script[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_');
            let own = script.match_indices(&format!("{name}=")).any(|(i, _)| !at(i));
            assert!(!own, "`{name}` is assigned without the private prefix: {script}");
        }
        assert!(!script.contains("exec \"$_oi_d\""), "Delve is a child, so the folder can be removed: {script}");
    }

    #[test]
    fn a_typed_go_run_gets_one_separator_before_the_program() {
        let mark = |args: &[&str]| {
            let mut args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            mark_program("go", &mut args);
            args
        };
        assert_eq!(mark(&["run", ".", "-tags", "prod"]), ["run", ".", "--", "-tags", "prod"]);
        assert_eq!(mark(&["run", ".", "--", "-x"]), ["run", ".", "--", "--", "-x"]);
        assert_eq!(mark(&["run", "main.go", "x.go"]), ["run", "main.go", "x.go"], "another file is a target");
        assert_eq!(mark(&["run", "."]), ["run", "."]);
        assert_eq!(mark(&["test", ".", "-x"]), ["test", ".", "-x"]);
    }

    #[test]
    fn flags_that_change_what_runs_are_refused_not_dropped() {
        for flag in ["-exec", "-C", "-o"] {
            assert!(delve("go", &["run", flag, "x", "."]).unwrap_err().message.contains(flag), "{flag}");
        }
        assert!(delve("go", &["test", "-json", "."]).unwrap_err().message.contains("-json"));
    }

    #[test]
    fn install_is_read_from_the_run_parameter() {
        let mut config = RunConfig {
            id: "c".into(),
            name: "c".into(),
            kind: "go".into(),
            command: "go".into(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: Some("delve".into()),
            allow_parallel: false,
            extras: Default::default(),
        };
        assert!(go_debug(&config) && !install(&config));
        config.extras.params.insert(INSTALL_PARAM.into(), "true".into());
        assert!(install(&config));
    }
}
