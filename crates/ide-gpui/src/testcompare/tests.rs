use super::*;
use crate::cpptests::{CppFramework, parser};
use crate::testtree::{Event, Results, Status};
use serde::Deserialize;

/// A failure's output and the values Show Diff opens for it, from l0ng-ai/openidea's tests of the same readers.
#[derive(Deserialize)]
struct Case {
    name: String,
    /// `output` as the tree holds it, or the C++ framework that printed it.
    kind: String,
    output: String,
    /// The C++ test in the tree.
    #[serde(default)]
    path: Vec<String>,
    expected: Option<String>,
    actual: Option<String>,
    labels: Option<(String, String)>,
}

fn lines(text: &str) -> Vec<String> {
    text.split('\n').map(str::to_owned).collect()
}

/// The values of the C++ test at `path` when `output` goes through its framework's parser.
fn compared(framework: CppFramework, path: &[String], output: &str) -> Option<Comparison> {
    let (mut parser, mut results) = (parser(framework), Results::default());
    for line in output.split('\n') {
        results.apply(parser.feed(line));
    }
    results.apply(parser.end());
    of(results.get(results.find(path)?)?)
}

#[test]
fn values_are_read_from_what_each_framework_prints() {
    let cases: Vec<Case> = serde_json::from_str(include_str!("cases.json")).unwrap();
    let mut wrong = Vec::new();
    for case in &cases {
        let found = match case.kind.as_str() {
            "output" => parse(&case.output.split('\n').collect::<Vec<_>>()),
            "gtest" => compared(CppFramework::Gtest, &case.path, &case.output),
            "catch2" => compared(CppFramework::Catch2, &case.path, &case.output),
            _ => compared(CppFramework::Doctest, &case.path, &case.output),
        };
        let found = found.map(|c| (c.expected, c.actual, c.labels.map(|l| (l.0.to_owned(), l.1.to_owned()))));
        let wanted = case.expected.clone().zip(case.actual.clone()).map(|(e, a)| (e, a, case.labels.clone()));
        if found != wanted {
            wrong.push(format!("{}\n{}\n  wanted {wanted:?}\n  found  {found:?}", case.name, case.output));
        }
    }
    assert!(wrong.is_empty(), "{} of {}:\n{}", wrong.len(), cases.len(), wrong.join("\n\n"));
}

#[test]
fn long_values_and_long_output_are_read_in_time() {
    let started = std::time::Instant::now();
    let path = [String::from("t")];
    let json = |n: usize| format!("{{{}{n}}}", "\\\"k\\\":1,".repeat(50_000));
    let (left, right) = (json(1), json(2));
    let output = format!(
        "{}\nd.cpp:9:\nTEST CASE:  t\n\nd.cpp:9: ERROR: CHECK( s==t ) is NOT correct!\n  \
         values: CHECK( {left} == {right} )\n\n0.000043 s: t",
        "=".repeat(79)
    );
    let found = compared(CppFramework::Doctest, &path, &output).unwrap();
    assert!(found.expected == left && found.actual == right);

    let long = "x".repeat(1_000_000);
    let text =
        format!("g.cpp:7: Failure\nExpected equality of these values:\n  s\n    Which is: \"{long}\\n\"\n  \"y\"\n");
    let found = printed(&lines(&text)).unwrap();
    assert!(found.expected == format!("{long}\n") && found.actual == "y");

    let mut text =
        "g.cpp:7: Failure\nExpected equality of these values:\n  a\n    Which is: a{\n  b\n    Which is: b{\n\n"
            .to_owned();
    (0..50_000).for_each(|i| text.push_str(&format!("request {i} (done\n")));
    let found = printed(&lines(&text)).unwrap();
    assert_eq!((&*found.expected, &*found.actual), ("a{", "b{"));
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
}

#[test]
fn the_runners_own_values_win_over_what_its_lines_read_as() {
    let path = vec!["QuoteTest".to_owned(), "testCarrierNote".to_owned()];
    let reported = Comparison::new("'expected: <air> but was: <sea>'", "'expected: <air>'");
    let output = |line: &str| Event::Output { path: path.clone(), line: line.to_owned() };
    let mut results = Results::default();
    results.apply(vec![
        output("Expected: 'expected: <air> but was: <sea>'"),
        output("Actual: 'expected: <air>'"),
        Event::Result { path: path.clone(), status: Status::Failed, ms: None },
    ]);
    let node = |r: &Results| of(r.get(r.find(&path).unwrap()).unwrap());
    assert_eq!(node(&results), Some(Comparison::new("air", "sea")));
    results.apply(vec![Event::Comparison { path: path.clone(), comparison: reported.clone() }]);
    assert_eq!(node(&results), Some(reported));
}
