//! TRX reports of `dotnet test` (`--logger trx`, Microsoft.Testing.Platform's `--report-trx`): one result per test,
//! named by its definition, so data rows of a parameterized test share their method.

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use std::collections::HashMap;

/// Lines kept of a test's output, its stack trace or its message.
const MAX_LINES: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    Failed,
    Skipped,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TestResult {
    /// The test assembly as the report writes it (an absolute path).
    pub assembly: String,
    /// Full class name with its namespace.
    pub class: String,
    pub method: String,
    /// The data row (`Adds(a: 1, b: 2)`), when it differs from the method.
    pub case: Option<String>,
    pub outcome: Outcome,
    pub duration_ms: Option<f64>,
    /// The failure message, its stack trace and what the test printed.
    pub output: Vec<String>,
}

fn attr(e: &BytesStart, name: &str) -> String {
    e.attributes()
        .flatten()
        .find(|a| a.key.as_ref() == name)
        .and_then(|a| a.normalized_value(XmlVersion::Implicit1_0).ok())
        .map(Into::into)
        .unwrap_or_default()
}

/// `00:00:01.0157840` in milliseconds.
fn duration_ms(text: &str) -> Option<f64> {
    let mut parts = text.splitn(3, ':').map(str::parse::<f64>);
    let (h, m, s) = (parts.next()?.ok()?, parts.next()?.ok()?, parts.next()?.ok()?);
    Some((h * 3600. + m * 60. + s) * 1000.)
}

#[derive(Default)]
struct Raw {
    id: String,
    name: String,
    outcome: String,
    duration: String,
    output: Vec<String>,
}

/// The results of a report; `None` when `xml` is not a complete TRX report.
pub fn parse(xml: &str) -> Option<Vec<TestResult>> {
    let mut reader = Reader::from_str(xml.trim_start_matches('\u{feff}'));
    let mut results: Vec<Raw> = Vec::new();
    // Test id → assembly, class, method.
    let mut definitions: HashMap<String, (String, String, String)> = HashMap::new();
    let (mut definition, mut in_result, mut text) = (None::<String>, false, None::<String>);
    let (mut root, mut closed) = (false, false);
    loop {
        let event = reader.read_event().ok()?;
        match &event {
            Event::Start(e) | Event::Empty(e) => {
                let open = matches!(event, Event::Start(_));
                match e.local_name().as_ref() {
                    "TestRun" => root = true,
                    _ if !root => return None,
                    "UnitTestResult" => {
                        results.push(Raw {
                            id: attr(e, "testId"),
                            name: attr(e, "testName"),
                            outcome: attr(e, "outcome"),
                            duration: attr(e, "duration"),
                            output: Vec::new(),
                        });
                        in_result = open;
                    }
                    "UnitTest" => definition = open.then(|| attr(e, "id")),
                    "TestMethod" => {
                        if let Some(id) = &definition {
                            definitions
                                .insert(id.clone(), (attr(e, "codeBase"), attr(e, "className"), attr(e, "name")));
                        }
                    }
                    "Message" | "StackTrace" | "StdOut" | "StdErr" if in_result && open => text = Some(String::new()),
                    _ => {}
                }
            }
            Event::Text(t) => {
                if let Some(out) = &mut text {
                    out.push_str(t);
                }
            }
            Event::CData(t) => {
                if let Some(out) = &mut text {
                    out.push_str(t);
                }
            }
            Event::GeneralRef(r) => {
                if let Some(out) = &mut text {
                    out.push_str(&quick_xml::escape::unescape(&format!("&{};", &**r)).ok()?);
                }
            }
            Event::End(e) => match e.local_name().as_ref() {
                "UnitTestResult" => in_result = false,
                "UnitTest" => definition = None,
                "TestRun" => closed = true,
                "Message" | "StackTrace" | "StdOut" | "StdErr" => {
                    if let (Some(out), Some(result)) = (text.take(), results.last_mut()) {
                        result.output.extend(out.trim_end().lines().take(MAX_LINES).map(str::to_owned));
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    if !closed {
        return None;
    }
    let named = results.into_iter().filter_map(|r| {
        let (assembly, class, name) = definitions.get(&r.id)?;
        let class = class.split(',').next().unwrap_or_default().to_owned();
        let of_class = |name: &str| name.strip_prefix(&format!("{class}.")).unwrap_or(name).to_owned();
        // xUnit v3 on Microsoft.Testing.Platform names the method with its class.
        let method = of_class(name.split('(').next().unwrap_or_default().trim());
        if class.is_empty() || method.is_empty() || assembly.is_empty() {
            return None;
        }
        let case = Some(of_class(&r.name)).filter(|c| !c.is_empty() && *c != method);
        let outcome = match r.outcome.as_str() {
            "Passed" => Outcome::Passed,
            "NotExecuted" | "Inconclusive" | "Pending" => Outcome::Skipped,
            _ => Outcome::Failed,
        };
        Some(TestResult {
            assembly: assembly.clone(),
            class,
            method,
            case,
            outcome,
            duration_ms: duration_ms(&r.duration),
            output: r.output,
        })
    });
    Some(named.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPORT: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<TestRun id="1" name="x" xmlns="http://microsoft.com/schemas/VisualStudio/TeamTest/2010">
  <Results>
    <UnitTestResult testId="a" testName="Shop.Tests.CartTests.Adds" duration="00:00:01.5000000" outcome="Passed" />
    <UnitTestResult testId="b" testName="Shop.Tests.CartTests.Rate(kg: 2)" duration="00:00:00.0100000" outcome="Failed">
      <Output><StdOut>seen &lt;2&gt;</StdOut><ErrorInfo><Message>Expected: 1
Actual:   2</Message><StackTrace>   at Shop.Tests.CartTests.Rate(Int32 kg) in /p/CartTests.cs:line 12</StackTrace></ErrorInfo></Output>
    </UnitTestResult>
    <UnitTestResult testId="c" testName="Later" outcome="NotExecuted" />
  </Results>
  <TestDefinitions>
    <UnitTest name="a" id="a"><TestMethod codeBase="/p/bin/Tests.dll" className="Shop.Tests.CartTests" name="Adds" /></UnitTest>
    <UnitTest name="b" id="b"><TestMethod codeBase="/p/bin/Tests.dll" className="Shop.Tests.CartTests" name="Shop.Tests.CartTests.Rate(kg: 2)" /></UnitTest>
    <UnitTest name="c" id="c"><TestMethod codeBase="/p/bin/Tests.dll" className="Shop.Tests.CartTests, Tests" name="Later" /></UnitTest>
  </TestDefinitions>
  <ResultSummary outcome="Failed"><Output><StdOut>not a test's</StdOut></Output></ResultSummary>
</TestRun>"#;

    #[test]
    fn a_report_names_each_test_by_its_definition() {
        let results = parse(REPORT).unwrap();
        let named: Vec<_> = results.iter().map(|r| (r.method.as_str(), r.case.as_deref(), r.outcome)).collect();
        assert_eq!(
            named,
            [
                ("Adds", None, Outcome::Passed),
                ("Rate", Some("Rate(kg: 2)"), Outcome::Failed),
                ("Later", None, Outcome::Skipped)
            ]
        );
        assert!(results.iter().all(|r| r.class == "Shop.Tests.CartTests" && r.assembly == "/p/bin/Tests.dll"));
        assert_eq!(results[0].duration_ms, Some(1500.));
        assert_eq!(
            results[1].output,
            [
                "seen <2>",
                "Expected: 1",
                "Actual:   2",
                "   at Shop.Tests.CartTests.Rate(Int32 kg) in /p/CartTests.cs:line 12"
            ]
        );
    }

    #[test]
    fn a_truncated_or_other_file_is_no_report() {
        assert_eq!(parse(&REPORT[..REPORT.len() / 2]), None);
        assert_eq!(parse("<testsuite/>"), None);
        assert_eq!(parse(""), None);
    }
}
