//! `dotnet test` results (web `run/testing/dotnet.ts`): the run writes a TRX report per test assembly and target
//! framework, `dotnet` prints where, and the tree is read from them once the run ends. Under VSTest the IDE asks for
//! the report itself and deletes it when it is read; a Microsoft.Testing.Platform run writes one when its project has
//! the TrxReport extension and the configuration passes `--report-trx`.

use crate::links::FileTarget;
use crate::testtree::{Event, LineParser, Status};
use ide_run::RunConfig;
use ide_run::trx::{self, Outcome, TestResult};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Starts the file name of the reports the IDE asked for.
const PREFIX: &str = "openidea-tests";

static REPORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:[a-z]:[\\/]|/).*\.trx\s*$").unwrap());
static FRAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bin (.+\.(?:cs|fs|vb)):(?:line )?(\d+)").unwrap());

pub fn is_test_run(config: &RunConfig) -> bool {
    let dotnet = Path::new(&config.command).file_stem().is_some_and(|s| s == "dotnet");
    config.kind == "dotnet-test" || (dotnet && config.args.first().is_some_and(|a| a == "test"))
}

/// Whether the nearest `global.json` hands `dotnet test` to Microsoft.Testing.Platform, which knows no `--logger`.
fn testing_platform(dir: &Path) -> bool {
    dir.ancestors().find_map(|d| std::fs::read_to_string(d.join("global.json")).ok()).is_some_and(|text| {
        serde_json::from_str::<serde_json::Value>(&ide_core::jsonc::strip(&text))
            .is_ok_and(|j| j["test"]["runner"] == "Microsoft.Testing.Platform")
    })
}

/// The project file `args` name.
fn project_arg(args: &[String]) -> Option<usize> {
    args.iter().take_while(|a| *a != "--").position(|a| {
        let extension = Path::new(a).extension().map(|e| e.to_string_lossy().to_lowercase());
        extension.is_some_and(|e| matches!(e.as_str(), "csproj" | "fsproj" | "vbproj"))
    })
}

/// `dotnet test` as Microsoft.Testing.Platform takes it: the project after `--project`, xUnit's own filter options, and
/// the TRX report of xUnit v3 or of the TrxReport extension when the project has one.
fn platform_args(args: &[String], dir: &Path) -> Vec<String> {
    let mut args = args.to_vec();
    let at = project_arg(&args);
    let text = at.and_then(|at| std::fs::read_to_string(dir.join(&args[at])).ok()).unwrap_or_default();
    if let Some(at) = at.filter(|&at| at > 0 && args[at - 1] != "--project") {
        args.insert(at, "--project".into());
    }
    let xunit = text.contains("xunit.v3");
    if xunit && let Some(at) = args.iter().position(|a| a == "--filter").filter(|&at| at + 1 < args.len()) {
        let methods = args[at + 1].split('|').map(|term| {
            let term = term.replace('\\', "");
            let class = term.strip_prefix("FullyQualifiedName~").map(|class| format!("{class}*"));
            class.or_else(|| term.strip_prefix("FullyQualifiedName=").map(str::to_owned))
        });
        if let Some(methods) = methods.collect::<Option<Vec<_>>>() {
            args.splice(at..at + 2, methods.into_iter().flat_map(|m| ["--filter-method".to_owned(), m]));
        }
    }
    let report = if xunit {
        Some("--report-xunit-trx")
    } else {
        ["Extensions.TrxReport", "MSTest.Sdk"].iter().any(|p| text.contains(p)).then_some("--report-trx")
    };
    if let Some(report) = report.filter(|_| !args.iter().any(|a| a.starts_with("--report-"))) {
        let name = format!("{PREFIX}.trx");
        let at = args.iter().position(|a| a == "--").map_or(args.len(), |at| at + 1);
        args.splice(at..at, [report.to_owned(), format!("{report}-filename"), name]);
    }
    args
}

/// `config`, working in `dir`, writing the report the tree is read from.
pub fn with_report(mut config: RunConfig, dir: Option<&Path>) -> RunConfig {
    if config.args.iter().any(|a| a.contains(PREFIX)) {
        return config;
    }
    // `dotnet` reads `global.json` from the folder it works in: a project whose own folder selects the platform runs there.
    let nested = dir.filter(|dir| !testing_platform(dir)).zip(project_arg(&config.args)).and_then(|(dir, at)| {
        let file = dir.join(&config.args[at]);
        let own = file.parent().filter(|own| testing_platform(own))?.to_path_buf();
        Some((at, own, file.file_name()?.to_string_lossy().into_owned()))
    });
    if let Some((at, own, name)) = nested {
        config.args[at] = name;
        config.args = platform_args(&config.args, &own);
        config.cwd = Some(own.into());
        return config;
    }
    if let Some(dir) = dir.filter(|dir| testing_platform(dir)) {
        config.args = platform_args(&config.args, dir);
        return config;
    }
    let at = config.args.iter().position(|a| a == "--").unwrap_or(config.args.len());
    config.args.splice(at..at, ["--logger".to_owned(), format!("trx;LogFilePrefix={PREFIX}")]);
    config
}

static HOST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:Waiting for debugger to attach\.\.\.\s*)?Process Id:\s*([1-9]\d*),\s*Name:\s*\S+").unwrap()
});
static ESCAPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*m").unwrap());

/// Finds the test hosts that wait for a debugger in the output of a run, which arrives in pieces of any size.
#[derive(Default)]
pub struct HostWatch {
    pending: String,
}

impl HostWatch {
    pub fn push(&mut self, text: &str) -> Vec<u32> {
        self.pending.push_str(text);
        let Some(end) = self.pending.rfind('\n') else { return Vec::new() };
        let lines: String = self.pending.drain(..=end).collect();
        let pid = |line: &str| HOST.captures(ESCAPE.replace_all(line, "").trim())?[1].parse().ok();
        lines.lines().filter_map(pid).collect()
    }
}

/// What a debug run of the tests starts instead of `config`, working in `dir`: every test host prints its process id and
/// waits. `dotnet test` hides what a Microsoft.Testing.Platform host prints, so that project is run itself.
pub fn debug_launch(mut config: RunConfig, dir: Option<&Path>) -> RunConfig {
    // The line with the process id, whatever the language of the system.
    config.env.insert("DOTNET_CLI_UI_LANGUAGE".into(), "en".into());
    if !dir.is_some_and(testing_platform) {
        config.env.insert("VSTEST_HOST_DEBUG".into(), "1".into());
        return config;
    }
    let mut tool = vec!["run".to_owned(), "--no-launch-profile".to_owned()];
    let mut tests = vec!["--debug".to_owned()];
    let mut args = config.args.iter().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--" => tests.extend(args.by_ref().cloned()),
            "--project" | "--framework" | "-f" | "--configuration" | "-c" | "--runtime" | "-r" | "--verbosity"
            | "-v" => {
                tool.push(arg.clone());
                tool.extend(args.next().cloned());
            }
            "--no-build" | "--no-restore" => tool.push(arg.clone()),
            _ if arg.starts_with("-p:") => tool.push(arg.clone()),
            _ if tests.len() == 1 && arg.ends_with("proj") => tool.extend(["--project".to_owned(), arg.clone()]),
            _ => tests.push(arg.clone()),
        }
    }
    tool.push("--".into());
    tool.append(&mut tests);
    config.args = tool;
    config
}

/// `Shop.Tests (net10.0)`: the assembly, and the framework folder it was built into.
pub(crate) fn assembly_name(path: &str) -> String {
    let mut parts = path.rsplit(['/', '\\']);
    let file = parts.next().unwrap_or(path);
    let name = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    match parts.next().filter(|d| d.starts_with("net")) {
        Some(framework) => format!("{name} ({framework})"),
        None => name.to_owned(),
    }
}

fn events(result: TestResult) -> Vec<Event> {
    let mut path = vec![assembly_name(&result.assembly), result.class, result.method];
    path.extend(result.case);
    let status = match result.outcome {
        Outcome::Passed => Status::Passed,
        Outcome::Failed => Status::Failed,
        Outcome::Skipped => Status::Skipped,
    };
    let mut events = vec![Event::Result { path: path.clone(), status, ms: result.duration_ms }];
    for line in result.output {
        if let Some(m) = FRAME.captures(&line) {
            let target = FileTarget { path: m[1].to_owned(), line: m[2].parse().ok(), col: None, by_name: false };
            events.push(Event::Location { path: path.clone(), target });
        }
        events.push(Event::Output { path: path.clone(), line });
    }
    events
}

/// Collects the reports the run names; the tree is filled when it ends.
#[derive(Default)]
pub struct TrxParser {
    reports: Vec<PathBuf>,
}

impl LineParser for TrxParser {
    fn feed(&mut self, line: &str) -> Vec<Event> {
        // The absolute path, whatever language the text before it is in.
        if let Some(m) = REPORT.find(line) {
            let path = PathBuf::from(m.as_str().trim());
            if !self.reports.contains(&path) {
                self.reports.push(path);
            }
        }
        Vec::new()
    }

    fn end(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        for path in std::mem::take(&mut self.reports) {
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            match trx::parse(&text) {
                Some(results) => out.extend(results.into_iter().flat_map(events)),
                None => tracing::warn!("not a TRX report: {}", path.display()),
            }
            let ours = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(PREFIX));
            if ours && std::fs::remove_file(&path).is_ok() {
                // `TestResults`, once nothing else is in it.
                path.parent().map(std::fs::remove_dir);
            }
        }
        out
    }
}

/// The arguments that run only `failed` again: `--filter` with the tests' full names (a data row reruns its method).
pub fn rerun_args(args: &[String], failed: &[&Vec<String>]) -> Option<Vec<String>> {
    // As [`platform_args`] wrote them.
    let xunit = args.iter().any(|a| a == "--report-xunit-trx");
    let mut names: Vec<String> = Vec::new();
    for path in failed {
        let [_, class, method, ..] = path.as_slice() else { return None };
        let name = format!("{class}.{method}");
        let escaped: String =
            name.chars().flat_map(|c| r"\()&|=!~".contains(c).then_some('\\').into_iter().chain([c])).collect();
        let term = if xunit { name } else { format!("FullyQualifiedName={escaped}") };
        if !names.contains(&term) {
            names.push(term);
        }
    }
    if names.is_empty() {
        return None;
    }
    let mut out = crate::testtree::drop_flag(args, &["--filter", "--filter-method"]);
    let at = out.iter().position(|a| a == "--").unwrap_or(out.len());
    if xunit {
        out.splice(at..at, names.into_iter().flat_map(|name| ["--filter-method".to_owned(), name]));
    } else {
        out.splice(at..at, ["--filter".to_owned(), names.join("|")]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn config(args: &[&str]) -> RunConfig {
        serde_json::from_value(serde_json::json!({
            "id": "t", "name": "t", "kind": "dotnet-test", "command": "dotnet", "args": args, "cwd": null,
            "env": {}, "detected": false, "isTest": true, "debugAdapter": null, "allowParallel": false
        }))
        .unwrap()
    }

    #[test]
    fn a_debug_run_waits_and_its_hosts_are_found() {
        let vstest = debug_launch(config(&["test", "A.csproj"]), None);
        assert_eq!((vstest.env["VSTEST_HOST_DEBUG"].as_str(), vstest.args.len()), ("1", 2));

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("global.json"), r#"{"test":{"runner":"Microsoft.Testing.Platform"}}"#).unwrap();
        let given = ["test", "A.csproj", "--framework", "net10.0", "--filter", "Name=B", "--", "--timeout", "1m"];
        let platform = debug_launch(config(&given), Some(dir.path()));
        let expected =
            "run --no-launch-profile --project A.csproj --framework net10.0 -- --debug --filter Name=B --timeout 1m";
        assert_eq!(platform.args.join(" "), expected);

        let mut watch = HostWatch::default();
        assert!(watch.push("Host debugging is enabled.\nProcess Id: 17").is_empty());
        assert_eq!(watch.push("915, Name: dotnet\nWaiting for debugger to attach... ").as_slice(), [17915]);
        assert_eq!(watch.push("Process Id: 19567, Name: Tests\nProcess Id: none\n").as_slice(), [19567]);
    }

    #[test]
    fn the_report_logger_goes_before_the_runner_options_and_only_to_vstest() {
        let dir = tempfile::tempdir().unwrap();
        let args = with_report(config(&["test", "a.csproj", "--", "RunConfiguration.x=1"]), Some(dir.path())).args;
        assert_eq!(args[2..4], ["--logger", "trx;LogFilePrefix=openidea-tests"]);
        assert_eq!(args[4], "--");
        assert_eq!(with_report(RunConfig { args: args.clone(), ..config(&[]) }, None).args, args);
        std::fs::write(dir.path().join("global.json"), r#"{"test":{"runner":"Microsoft.Testing.Platform"}}"#).unwrap();
        assert_eq!(with_report(config(&["test"]), Some(dir.path())).args, ["test"]);
    }

    #[test]
    fn a_testing_platform_project_runs_in_its_folder_with_its_own_options() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("T");
        std::fs::create_dir(&own).unwrap();
        std::fs::write(own.join("T.csproj"), r#"<PackageReference Include="xunit.v3.mtp-v2" Version="3.2.0" />"#)
            .unwrap();
        std::fs::write(own.join("global.json"), r#"{"test":{"runner":"Microsoft.Testing.Platform"}}"#).unwrap();
        let given = config(&["test", "T/T.csproj", "--filter", "FullyQualifiedName=N.C+D.M|FullyQualifiedName~N.E"]);
        let run = with_report(given, Some(dir.path()));
        assert_eq!(run.cwd.as_ref().map(|d| d.0.to_path_buf()), Some(own.clone()));
        assert_eq!(
            run.args.join(" "),
            "test --project T.csproj --filter-method N.C+D.M --filter-method N.E* \
             --report-xunit-trx --report-xunit-trx-filename openidea-tests.trx"
        );
        let failed = ["T", "N.C", "M"].map(String::from).to_vec();
        let again = rerun_args(&run.args, &[&failed]).unwrap();
        assert_eq!(
            again[3..],
            ["--report-xunit-trx", "--report-xunit-trx-filename", "openidea-tests.trx", "--filter-method", "N.C.M"]
        );
        std::fs::write(own.join("T.csproj"), r#"<PackageReference Include="TUnit" Version="1.0.0" />"#).unwrap();
        assert_eq!(with_report(config(&["test", "T.csproj"]), Some(&own)).args, ["test", "--project", "T.csproj"]);
    }

    #[test]
    fn a_named_report_fills_the_tree_and_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let results = dir.path().join("TestResults");
        std::fs::create_dir(&results).unwrap();
        let report = results.join("openidea-tests_net10.0_1.trx");
        std::fs::write(
            &report,
            r#"<TestRun><Results><UnitTestResult testId="a" testName="N.C.Rate(kg: 2)" outcome="Failed"><Output><ErrorInfo><StackTrace>at N.C.Rate() in /p/C.cs:line 12</StackTrace></ErrorInfo></Output></UnitTestResult></Results><TestDefinitions><UnitTest id="a"><TestMethod codeBase="/p/bin/Debug/net10.0/T.dll" className="N.C" name="Rate"/></UnitTest></TestDefinitions></TestRun>"#,
        )
        .unwrap();
        let mut parser = TrxParser::default();
        assert!(parser.feed(&format!("Ergebnisdatei: {}", report.display())).is_empty());
        let events = parser.end();
        let path = ["T (net10.0)", "N.C", "Rate", "Rate(kg: 2)"].map(String::from).to_vec();
        assert!(matches!(&events[0], Event::Result { path: p, status: Status::Failed, .. } if *p == path));
        assert!(
            matches!(&events[1], Event::Location { target, .. } if target.path == "/p/C.cs" && target.line == Some(12))
        );
        assert!(!results.exists());
        let rerun = rerun_args(&config(&["test", "--filter", "X", "--", "y"]).args, &[&path]).unwrap();
        assert_eq!(rerun, ["test", "--filter", "FullyQualifiedName=N.C.Rate", "--", "y"]);
    }
}
