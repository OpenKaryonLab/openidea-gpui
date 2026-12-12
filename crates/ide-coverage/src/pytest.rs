//! Per-test coverage from pytest's own node ID and location. The plugin is private to this run.
//! No inference from hit counts, source names, or the order of collected tests.
use crate::CoverageSuite;
use ide_core::IpcPath;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

const PLUGIN: &str = "_openidea_pytest_contexts";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CoveringTest {
    pub id: String,
    pub source: IpcPath,
    /// Zero-based line of the test definition.
    pub line: u32,
    pub files: Vec<TestLines>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TestLines {
    pub path: IpcPath,
    /// Sorted, zero-based source lines executed by this test.
    pub lines: Vec<u32>,
}

impl CoverageSuite {
    pub fn covering_tests<'a>(&'a self, path: &'a Path, line: u32) -> impl Iterator<Item = &'a CoveringTest> {
        self.tests
            .iter()
            .filter(move |t| t.files.iter().any(|f| f.path.0 == path && f.lines.binary_search(&line).is_ok()))
    }
}

pub(crate) fn install(
    out: &Path,
    env: &mut BTreeMap<String, String>,
    target: &[String],
    argv: &mut Vec<String>,
) -> bool {
    if !matches!(target, [flag, module, ..] if flag == "-m" && module == "pytest")
        || target.iter().any(|a| a == "--cov" || a.starts_with("--cov="))
    {
        return false;
    }
    let inherited = env.get("PYTHONPATH").cloned().or_else(|| std::env::var("PYTHONPATH").ok());
    let mut paths = vec![out.to_owned()];
    if let Some(existing) = inherited {
        paths.extend(std::env::split_paths(&existing));
    }
    let Some(path) = std::env::join_paths(paths).ok().and_then(|p| p.into_string().ok()) else { return false };
    if std::fs::write(out.join(format!("{PLUGIN}.py")), include_str!("pytest_contexts.py")).is_err() {
        return false;
    }
    env.insert("PYTHONPATH".into(), path);
    argv.extend(["-m".into(), "pytest".into(), "-p".into(), PLUGIN.into()]);
    argv.extend_from_slice(&target[2..]);
    true
}

pub(crate) fn collect(suite: &mut CoverageSuite, argv: &[String], dir: &Path, env: &BTreeMap<String, String>) {
    let Some(data) = env.get("COVERAGE_FILE").map(Path::new) else { return };
    let Some(out) = data.parent() else { return };
    let plugin = out.join(format!("{PLUGIN}.py"));
    if !plugin.is_file() {
        return;
    }
    suite.files.retain(|f| f.path.0 != plugin);
    let Some(export) = argv.iter().rposition(|arg| arg == "lcov") else { return };
    let Some((program, args)) = argv[..export].split_first() else { return };
    let Ok(result) = ide_core::process::prepare(Command::new(program).current_dir(dir))
        .args(args)
        .args(["json", "--show-contexts", "--fail-under=0", "-o", "-"])
        .envs(env)
        .output()
    else {
        return;
    };
    // Older coverage.py versions still provide aggregate LCOV.
    if result.status.success() {
        suite.tests = parse(&result.stdout, dir, &plugin);
    }
}

#[derive(Deserialize)]
struct Report {
    files: BTreeMap<String, File>,
}

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    contexts: BTreeMap<String, Vec<String>>,
}

fn parse(json: &[u8], dir: &Path, plugin: &Path) -> Vec<CoveringTest> {
    let Ok(report) = serde_json::from_slice::<Report>(json) else { return Vec::new() };
    let mut tests = BTreeMap::<(String, PathBuf, u32), BTreeMap<PathBuf, BTreeSet<u32>>>::new();
    for (name, file) in report.files {
        let path = dir.join(name);
        if path == plugin {
            continue;
        }
        for (line, contexts) in file.contexts {
            let Some(line) = line.parse::<u32>().ok().and_then(|n| n.checked_sub(1)) else { continue };
            for context in contexts {
                let Some(label) = context.strip_prefix("openidea:") else { continue };
                let Ok(test) = serde_json::from_str::<(String, PathBuf, u32)>(label) else { continue };
                if !test.0.is_empty() && test.1.is_absolute() {
                    tests.entry(test).or_default().entry(path.clone()).or_default().insert(line);
                }
            }
        }
    }
    tests
        .into_iter()
        .map(|((id, source, line), files)| CoveringTest {
            id,
            source: source.into(),
            line,
            files: files
                .into_iter()
                .map(|(path, lines)| TestLines { path: path.into(), lines: lines.into_iter().collect() })
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregate_reports_and_user_contexts_never_imply_test_ids() {
        let json = br#"{"files":{"app.py":{"contexts":{"1":["","my test","openidea:bad"]}}}}"#;
        assert!(parse(json, Path::new("root"), Path::new("plugin")).is_empty());
        let suite = crate::lcov::parse("SF:app.py\nDA:1,3\n", Path::new("root")).finish("lcov");
        assert_eq!(suite.covering_tests(Path::new("root/app.py"), 0).count(), 0);
    }
}
