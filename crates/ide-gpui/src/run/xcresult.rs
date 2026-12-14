//! A local Xcode test run writes one xcresult bundle. xcresulttool reports tests (including Swift
//! Testing) with their identifiers and nested failure messages after xcodebuild exits.
use crate::links::{FileTarget, Link, find_links};
use crate::testtree::{Event, LineParser, Status, duration_ms};
use ide_run::RunConfig;
use ide_run::xcode::RESULT_BUNDLE_PARAM;
use serde_json::Value;
use std::path::PathBuf;

pub(crate) struct Bundle {
    path: PathBuf,
    _dir: Option<tempfile::TempDir>,
}

impl Bundle {
    pub(super) fn prepare(config: &mut RunConfig) -> std::io::Result<Option<Self>> {
        if config.kind != "xcode-test" || config.extras.target.is_some() {
            return Ok(None);
        }
        // Coverage owns its own bundle and needs it again for xccov.
        if let Some(path) = config.extras.params.get(RESULT_BUNDLE_PARAM) {
            return Ok(Some(Self { path: path.into(), _dir: None }));
        }
        let dir = tempfile::Builder::new().prefix("openidea-xcode-").tempdir()?;
        let path = dir.path().join("tests.xcresult");
        config.extras.params.insert(RESULT_BUNDLE_PARAM.into(), path.to_string_lossy().into_owned());
        Ok(Some(Self { path, _dir: Some(dir) }))
    }

    pub(super) async fn read(self, host: &ide_host::Host, window: &str) -> ide_core::IdeResult<Vec<Event>> {
        use ide_host::ops::run::run_xcode_test_results;
        // A build error may prevent the test action from starting.
        if !self.path.exists() {
            return Ok(vec![]);
        }
        let text = run_xcode_test_results(host, window, self.path.clone()).await?;
        parse(&text).map_err(|e| ide_core::IdeError::invalid(format!("Invalid xcresult test report. {e}")))
    }
}

pub(crate) struct Console;
impl LineParser for Console {
    fn feed(&mut self, _: &str) -> Vec<Event> {
        Vec::new()
    }
}

fn parse(text: &str) -> serde_json::Result<Vec<Event>> {
    let report: Value = serde_json::from_str(text)?;
    let mut events = Vec::new();
    for node in report["testNodes"].as_array().into_iter().flatten() {
        visit(node, &[], &mut events);
    }
    Ok(events)
}

fn visit(node: &Value, parent: &[String], out: &mut Vec<Event>) {
    // Limit path depth before the results tree materialises its ancestors.
    if parent.len() >= 32 {
        return;
    }
    let field = |key: &str| node[key].as_str().unwrap_or_default().trim();
    let name = field("name");
    let ty = field("nodeType");
    let mut path = parent.to_vec();
    match ty {
        "Unit test bundle" | "UI test bundle" | "Test Bundle" => {
            path = vec![name.trim_end_matches(".xctest").to_owned()]
        }
        "Test Suite" => path.push(name.to_owned()),
        "Test Case" => {
            // A display name can differ from what -only-testing expects. nodeIdentifier is
            // relative to the bundle, and includes the class for XCTest and the suite for Swift.
            let id = field("nodeIdentifier");
            // The URL carries the exact -only-testing identifier. XCTest omits the
            // parentheses on methods here, while Swift Testing keeps them.
            let url = field("nodeIdentifierURL");
            if let Some(tail) = url.strip_prefix("test://").and_then(|s| s.splitn(3, '/').nth(2))
                && !tail.is_empty()
                && tail.len() <= 4096
            {
                path = tail.split('/').take(32).map(ide_language::decode_uri_component).collect();
                if path.len() >= 32 || path.iter().any(String::is_empty) {
                    return;
                }
            } else if id.contains('/') && id.len() <= 4096 {
                let parts: Vec<_> = id.split('/').filter(|s| !s.is_empty()).collect();
                if parts.len() > 30 {
                    return;
                }
                path.truncate(usize::from(path.first().is_some_and(|p| Some(p.as_str()) != parts.first().copied())));
                path.extend(parts.into_iter().map(str::to_owned));
            } else {
                path.push(if id.is_empty() { name } else { id }.to_owned());
            }
            let status = match field("result") {
                "Passed" | "Expected Failure" => Status::Passed,
                "Skipped" | "Not Run" => Status::Skipped,
                "Failed" => Status::Failed,
                _ => return,
            };
            let ms = node["durationInSeconds"]
                .as_f64()
                .map(|seconds| seconds * 1000.0)
                .or_else(|| duration_ms(field("duration")));
            out.push(Event::Result { path: path.clone(), status, ms });
        }
        "Failure Message" | "Skip Message" if !parent.is_empty() => {
            for line in name.lines() {
                out.push(Event::Output { path: path.clone(), line: line.into() });
            }
            let at = &node["sourceLocation"];
            if let Some(file) = at["filePath"].as_str().filter(|p| !p.is_empty()) {
                let line = at["lineNumber"].as_u64().and_then(|n| u32::try_from(n).ok());
                let target = FileTarget { path: file.to_owned(), line, col: None, by_name: false };
                out.push(Event::Location { path: path.clone(), target });
            } else if let Some(target) = find_links(name).into_iter().find_map(|l| match l {
                Link::File { target, .. } => Some(target),
                _ => None,
            }) {
                out.push(Event::Location { path: path.clone(), target });
            }
        }
        _ => {}
    }
    for child in node["children"].as_array().into_iter().flatten() {
        visit(child, &path, out);
    }
}

pub(crate) fn rerun_args(args: &[String], failed: &[&Vec<String>]) -> Option<Vec<String>> {
    if failed.is_empty() {
        return None;
    }
    let mut out: Vec<_> = args.iter().filter(|arg| !arg.starts_with("-only-testing:")).cloned().collect();
    for path in failed {
        let id = path.join("/");
        if id.is_empty() {
            return None;
        }
        out.push(format!("-only-testing:{id}"));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testtree::{Results, rerun_failed};
    #[test]
    fn xcresult_builds_the_tree_and_reruns_the_failed_identifier() {
        let events = parse(include_str!("../../tests/fixtures/xcresult-tests.json")).unwrap();
        assert!(events.iter().any(
            |e| matches!(e,Event::Location{target,..} if target.path=="CartTests.swift" && target.line==Some(14))
        ));
        assert!(events.iter().any(|e| matches!(e,Event::Output{line,..} if line.contains("XCTAssertEqual"))));
        let mut results = Results::default();
        results.apply(events);
        assert_eq!(results.total_ms(), Some(125.));
        assert_eq!(results.failed_paths(), [["CartTests", "Cart", "testTotal"]]);
        let swift = vec!["CartTests".to_owned(), "Cart".into(), "addsItem()".into()];
        assert_eq!(results.state_of(&swift), Some(Status::Passed));
        assert_eq!(rerun_args(&[], &[&swift]).unwrap(), ["-only-testing:CartTests/Cart/addsItem()"]);
        let mut c = super::super::xcode::command(
            std::path::Path::new("."),
            "xcodebuild",
            &["test", "-scheme", "Cart", "-only-testing:CartTests/Cart"],
        );
        c.kind = "xcode-test".into();
        c.is_test = true;
        let rerun = rerun_failed(&c, &results.failed_paths()).unwrap();
        assert_eq!(rerun.args, ["test", "-scheme", "Cart", "-only-testing:CartTests/Cart/testTotal"]);
        let bundle = Bundle::prepare(&mut c).unwrap().unwrap();
        let path = bundle.path.clone();
        assert_eq!(c.extras.params[RESULT_BUNDLE_PARAM], path.to_string_lossy());
        drop(bundle);
        assert!(!path.parent().unwrap().exists());
    }
}
