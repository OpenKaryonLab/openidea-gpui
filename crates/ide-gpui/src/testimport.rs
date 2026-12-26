//! Import Tests from File: a results tree from the XML that Export Test Results (ours or IDEA's, `<testrun>`) writes, or
//! from a JUnit XML report (`<testsuites>`, `<testsuite>`).

use crate::links::FileTarget;
use crate::testcompare::Comparison;
use crate::testtree::{Event, Results, Status};
use regex::{Captures, Regex};
use roxmltree::{Document, Node, ParsingOptions};
use std::collections::HashMap;
use std::sync::LazyLock;

/// Stand for ESC and the BEL that ends some of its sequences, which XML can't hold, until the text is read.
const ESC: char = '\u{e01b}';
const BEL: char = '\u{e007}';

static REFERENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<!\[CDATA\[.*?\]\]>|(?:&#(?:x[\da-f]+|\d+);)+").unwrap());
static SEQUENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("\u{e01b}(?:\\][^\u{e007}\u{e01b}\n]*(?:\u{e007}|\u{e01b}\\\\)|\\[[0-?]*[ -/]*[@-~]|[@-Z\\\\^_])")
        .unwrap()
});
static JAVA_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^java:\w+://([^/]+)").unwrap());
static FILE_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^file://(.+?)(?::(\d+))?$").unwrap());

pub struct Imported {
    pub results: Results,
    /// The run's name, when the file has one.
    pub name: Option<String>,
    /// Lines printed by a suite as a whole that belong to no group of the tree.
    pub output: Vec<String>,
}

/// `None` for a file that isn't a test report.
pub fn parse(xml: &str) -> Option<Imported> {
    let xml = parseable(xml);
    let options = ParsingOptions { allow_dtd: true, ..ParsingOptions::default() };
    let doc = Document::parse_with_options(&xml, options).ok()?;
    let root = doc.root_element();
    let mut read = Reader::default();
    let mut name = None;
    match root.tag_name().name() {
        "testrun" => {
            name = attr(root, "name").filter(|n| !n.is_empty());
            read.test_run(root);
        }
        "testsuites" | "testsuite" => read.suite(root, &[]),
        _ => return None,
    }
    read.results.finish(None);
    Some(Imported { results: read.results, name, output: read.rest })
}

/// Reports carry what tests printed, control characters included, raw or as `&#27;`. No XML parser accepts them. In
/// CDATA a reference is plain text.
fn parseable(xml: &str) -> String {
    let xml = REFERENCE.replace_all(xml, |c: &Captures| {
        let all = &c[0];
        if all.starts_with('<') { all.to_owned() } else { references(all) }
    });
    let valid = |c: char| match c {
        '\u{1b}' => Some(ESC),
        '\u{7}' => Some(BEL),
        '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => None,
        c => Some(c),
    };
    let text: String = xml.chars().filter_map(valid).collect();
    text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}').to_owned()
}

/// A run of character references without those XML refuses. Xalan writes an emoji as two, a surrogate each.
fn references(run: &str) -> String {
    let mut out = String::new();
    let mut high = None;
    for reference in run.split_inclusive(';') {
        let digits = &reference[2..reference.len() - 1];
        let code = match digits.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => digits.parse(),
        };
        let Ok(code) = code else { continue };
        match (code, high.take()) {
            (0xd800..=0xdbff, _) => high = Some(code),
            (0xdc00..=0xdfff, Some(high)) => {
                out.extend(char::from_u32(0x10000 + ((high - 0xd800) << 10) + (code - 0xdc00)))
            }
            (0x1b, _) => out.push(ESC),
            (0x07, _) => out.push(BEL),
            (0..=0x08 | 0x0b | 0x0c | 0x0e..=0x1f | 0xfffe | 0xffff | 0xdc00..=0xdfff, _) => {}
            _ => out.push_str(reference),
        }
    }
    out
}

fn plain(text: &str) -> String {
    SEQUENCE.replace_all(text, "").replace([ESC, BEL], "")
}

fn attr(e: Node, name: &str) -> Option<String> {
    e.attribute(name).map(plain)
}

fn number(value: Option<&str>) -> Option<f64> {
    value?.trim().parse().ok().filter(|n: &f64| n.is_finite())
}

fn line_number(value: Option<&str>) -> Option<u32> {
    value?.trim().parse().ok()
}

fn named<'a, 'i>(e: Node<'a, 'i>, names: &'a [&str]) -> impl Iterator<Item = Node<'a, 'i>> {
    e.children().filter(move |c| c.is_element() && names.contains(&c.tag_name().name()))
}

fn text_of<'a, 'i: 'a>(elements: impl Iterator<Item = Node<'a, 'i>>) -> String {
    let texts = elements.flat_map(|e| e.descendants()).filter(|n| n.is_text()).filter_map(|n| n.text());
    plain(&texts.collect::<String>())
}

fn trim_lines(text: &str) -> String {
    text.replace("\r\n", "\n").trim_start_matches('\n').trim_end().to_owned()
}

fn file_target(file: &str, line: Option<u32>) -> FileTarget {
    FileTarget { path: file.replace('\\', "/"), line, col: None, by_name: false }
}

/// The first line of the test class in a failure's stack trace.
fn jvm_failure_site(class: &str, trace: &str) -> Option<FileTarget> {
    let outer = class.split('$').next().unwrap_or(class);
    let frame = Regex::new(&format!(
        r"at (?:\S*/)?({}(?:\$[\w$]+)?)\.[^()\n]+\(([\w$-]+\.(?:java|kt|groovy|scala)):(\d+)\)",
        regex::escape(outer)
    ));
    let found = frame.ok()?.captures(trace)?;
    let file = &found[2];
    let path = found[1]
        .rsplit_once('.')
        .map_or_else(|| file.to_owned(), |(package, _)| format!("{}/{file}", package.replace('.', "/")));
    Some(FileTarget { path, line: found[3].parse().ok(), col: None, by_name: true })
}

/// A failure's message and details, which often begin with the message (`java.lang.AssertionError: message`).
fn failure_text(failure: Node) -> String {
    let message = trim_lines(&attr(failure, "message").unwrap_or_default());
    let details = trim_lines(&text_of(std::iter::once(failure)));
    let head = details.split('\n').take(message.split('\n').count()).collect::<Vec<_>>().join("\n");
    if head == message || head.ends_with(&format!(": {message}")) {
        return details;
    }
    [message, details].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n")
}

fn printed_by(e: Node) -> String {
    let texts = named(e, &["system-out", "system-err"]).map(|o| trim_lines(&text_of(std::iter::once(o))));
    texts.filter(|t| !t.trim().is_empty()).collect::<Vec<_>>().join("\n")
}

#[derive(Default)]
struct Reader {
    results: Results,
    used: HashMap<Vec<String>, u32>,
    rest: Vec<String>,
    /// Suites whose set-up or tear-down failed though none of their tests did: failures no test counts.
    failed_suites: u32,
}

impl Reader {
    /// Sibling tests may share a name (repeated or parameterized ones), tree paths may not: later ones are numbered.
    fn unique(&mut self, parent: &[String], name: &str) -> Vec<String> {
        let path = |name: String| parent.iter().cloned().chain([name]).collect::<Vec<_>>();
        let first = path(name.to_owned());
        let mut n = self.used.get(&first).copied().unwrap_or(0);
        let mut unique = first.clone();
        while self.used.contains_key(&unique) {
            n += 1;
            unique = path(format!("{name} #{n}"));
        }
        self.used.insert(first, n.max(1));
        self.used.insert(unique.clone(), 1);
        unique
    }

    /// Adds to a node's output whole: unlike a run's, there is no console that still has what a cap leaves out.
    fn output(&mut self, node: usize, text: &str) {
        if !text.is_empty() {
            self.results.nodes[node].output.extend(text.split('\n').map(str::to_owned));
        }
    }

    fn test_run(&mut self, root: Node) {
        self.tests_of(root, &[]);
        // A runner's own totals can exceed the tests it listed.
        let count = |name: &str| {
            let count = named(root, &["count"]).find(|c| c.attribute("name") == Some(name));
            line_number(count.and_then(|c| c.attribute("value"))).unwrap_or(0)
        };
        let failed = match self.failed_suites {
            0 => count("failed"),
            suites => count("failed").max(self.results.counts().failed + suites),
        };
        let ms = number(root.attribute("duration"));
        self.results.apply(vec![Event::Summary { passed: count("passed"), failed, skipped: count("ignored"), ms }]);
    }

    fn tests_of(&mut self, parent: Node, parent_path: &[String]) {
        for e in named(parent, &["suite", "test"]) {
            let name = attr(e, "name").unwrap_or_default();
            let path = self.unique(parent_path, &name);
            let node = self.results.node(&path);
            let status = match e.attribute("status") {
                Some("passed") => Some(Status::Passed),
                Some("failed" | "error") => Some(Status::Failed),
                Some("ignored" | "terminated") => Some(Status::Skipped),
                _ => None,
            };
            let output = trim_end_of_line(&text_of(named(e, &["output"]))).to_owned();
            let url = e.attribute("locationUrl").unwrap_or_default();
            let file = FILE_URL.captures(url).map(|m| file_target(&m[1], line_number(m.get(2).map(|l| l.as_str()))));
            // IDEA names the class (`java:test://com.acme.OrderTest/pay`); our tree has it above the test.
            let class = JAVA_URL.captures(url).map(|m| m[1].to_owned()).or_else(|| parent_path.last().cloned());
            let failure = || jvm_failure_site(&class?, &output);
            let shown = &mut self.results.nodes[node];
            shown.name = name;
            // A suite's result is that of its tests, unless it failed itself (set-up, tear-down).
            if e.tag_name().name() == "test" || status == Some(Status::Failed) {
                shown.own = status;
            }
            shown.ms = number(e.attribute("duration"));
            shown.location = file.or_else(|| (status == Some(Status::Failed)).then(failure).flatten());
            if let Some(diff) = named(e, &["diff"]).next() {
                let value = |name| attr(diff, name).unwrap_or_default();
                self.results.nodes[node].comparison = Some(Comparison::new(value("expected"), value("actual")));
            }
            self.output(node, &output);
            self.tests_of(e, &path);
            let shown = &self.results.nodes[node];
            let failed = |&c: &usize| self.results.status(c) == Some(Status::Failed);
            if shown.own == Some(Status::Failed) && !shown.children.is_empty() && !shown.children.iter().any(failed) {
                self.failed_suites += 1;
            }
        }
    }

    fn suite(&mut self, suite: Node, parent_path: &[String]) {
        let name = Some(suite).filter(|s| s.tag_name().name() == "testsuite").and_then(|s| attr(s, "name"));
        let name = name.unwrap_or_default();
        let mut suite_path = parent_path.to_vec();
        suite_path.extend(Some(name.clone()).filter(|n| !n.is_empty()));
        // The groups of this suite's own tests.
        let mut groups: Vec<Vec<String>> = Vec::new();
        for e in named(suite, &["testsuite", "testcase"]) {
            if e.tag_name().name() == "testsuite" {
                self.suite(e, &suite_path);
                continue;
            }
            let class = attr(e, "classname").unwrap_or_default();
            // node:test writes "test" for every class, jest-junit the test's own name: the suites say more.
            let tells = !class.is_empty() && class != "test" && Some(&class) != attr(e, "name").as_ref();
            let group = match (tells || suite_path.is_empty(), class.is_empty()) {
                (false, _) => suite_path.clone(),
                (true, true) => vec!["Tests".to_owned()],
                (true, false) => vec![class.clone()],
            };
            let class = if class.is_empty() { group.last().cloned().unwrap_or_default() } else { class };
            self.case(e, &class, &group);
            if !groups.contains(&group) {
                groups.push(group);
            }
        }
        // Gradle and others write what the tests printed once, for the whole suite.
        let printed = printed_by(suite);
        if printed.is_empty() {
            return;
        }
        let group = match &groups[..] {
            [one] => Some(one.clone()),
            _ => [suite_path, vec![name]].into_iter().find(|p| groups.contains(p)),
        };
        match group {
            Some(group) => {
                let node = self.results.node(&group);
                self.output(node, &printed);
            }
            None => self.rest.extend(printed.split('\n').map(str::to_owned)),
        }
    }

    fn case(&mut self, e: Node, class: &str, group: &[String]) {
        let failures: Vec<_> = named(e, &["failure", "error"]).collect();
        let skipped = named(e, &["skipped"]).next();
        // GoogleTest marks a disabled test only here.
        let status = e.attribute("status").unwrap_or_default();
        let not_run = ["notrun", "disabled", "skipped"].iter().any(|s| status.eq_ignore_ascii_case(s));
        let name = attr(e, "name").filter(|n| !n.is_empty()).unwrap_or_else(|| class.to_owned());
        let path = self.unique(group, &name);
        let node = self.results.node(&path);
        let failure =
            failures.iter().map(|f| failure_text(*f)).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n");
        let shown = &mut self.results.nodes[node];
        shown.name = name;
        shown.own = Some(match (failures.is_empty(), skipped.is_some() || not_run) {
            (false, _) => Status::Failed,
            (true, true) => Status::Skipped,
            (true, false) => Status::Passed,
        });
        shown.ms = number(e.attribute("time").map(|t| t.replace(',', "")).as_deref()).map(|s| s * 1000.);
        let file = e.attribute("file").filter(|f| !f.is_empty());
        shown.location =
            jvm_failure_site(class, &failure).or_else(|| Some(file_target(file?, line_number(e.attribute("line")))));
        self.output(node, &printed_by(e));
        self.output(node, &failure);
        if let Some(skipped) = skipped.filter(|_| failures.is_empty()) {
            self.output(node, &failure_text(skipped));
        }
    }
}

fn trim_end_of_line(text: &str) -> &str {
    text.strip_suffix('\n').map_or(text, |t| t.strip_suffix('\r').unwrap_or(t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testexport::{Info, xml};

    fn path(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    fn parsed(xml: &str) -> Results {
        parse(xml).expect("a report").results
    }

    /// The tree as `name[children]` and `name:status`.
    fn outline(r: &Results) -> String {
        fn of(r: &Results, i: usize) -> String {
            let n = r.get(i).unwrap();
            match n.children.is_empty() {
                true => format!("{}:{:?}", n.name, n.own.unwrap()),
                false => format!("{}[{}]", n.name, join(r, &n.children)),
            }
        }
        fn join(r: &Results, nodes: &[usize]) -> String {
            nodes.iter().map(|&i| of(r, i)).collect::<Vec<_>>().join(", ")
        }
        join(r, &r.roots)
    }

    fn output(r: &Results, names: &[&str]) -> Vec<String> {
        r.get(r.find(&path(names)).expect("the node")).unwrap().output.clone()
    }

    fn place(r: &Results, names: &[&str]) -> Option<(String, Option<u32>, bool)> {
        let node = r.get(r.find(&path(names)).expect("the node")).unwrap();
        node.location.as_ref().map(|t| (t.path.clone(), t.line, t.by_name))
    }

    #[test]
    fn exported_results_come_back_as_they_were() {
        let info = || Info { name: "go test ./calc", cwd: "/work/app", date: "today".into() };
        let mut run = Results::default();
        let result = |names: &[&str], status, ms| Event::Result { path: path(names), status, ms };
        let line = |names: &[&str], line: &str| Event::Output { path: path(names), line: line.into() };
        run.apply(vec![
            result(&["calc", "TestAdd"], Status::Passed, Some(3.)),
            line(&["calc", "TestAdd"], "a <b> & \"c\"\ttab"),
            line(&["calc", "TestAdd"], ""),
            line(&["calc", "TestAdd"], "  last"),
            result(&["calc", "TestSub"], Status::Failed, Some(12.)),
            line(&["calc", "TestSub"], "boom"),
            Event::Comparison { path: path(&["calc", "TestSub"]), comparison: Comparison::new("a\n\"b\"\t", "a\n<c>") },
            Event::Location { path: path(&["calc", "TestSub"]), target: file_target("calc/sub_test.go", Some(9)) },
            result(&["calc", "nested", "TestDiv"], Status::Skipped, None),
            Event::Summary { passed: 40, failed: 1, skipped: 2, ms: Some(40.) },
        ]);
        run.finish(Some(1));
        let text = xml(&run, &info());
        let report = parse(&text).unwrap();
        assert_eq!(report.name.as_deref(), Some("go test ./calc"));
        let r = report.results;
        assert_eq!(outline(&r), "calc[TestAdd:Passed, TestSub:Failed, nested[TestDiv:Skipped]]");
        assert_eq!((r.counts(), r.total_ms(), r.finished), (run.counts(), Some(40.), true));
        assert_eq!(output(&r, &["calc", "TestAdd"]), ["a <b> & \"c\"\ttab", "", "  last"]);
        assert_eq!(place(&r, &["calc", "TestSub"]), Some(("/work/app/calc/sub_test.go".into(), Some(9), false)));
        let failed = r.get(r.find(&path(&["calc", "TestSub"])).unwrap()).unwrap();
        assert_eq!(crate::testcompare::of(failed), Some(Comparison::new("a\n\"b\"\t", "a\n<c>")));
        assert_eq!(xml(&r, &info()), text);
    }

    #[test]
    fn ideas_own_export_is_read() {
        let r = parsed(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<testrun duration="20" footerText="Generated by IntelliJ IDEA" name="OrderTest">
  <count name="total" value="3"/>
  <root name="OrderTest" location="java:suite://com.acme.OrderTest"/>
  <suite locationUrl="java:suite://com.acme.OrderTest" name="OrderTest" status="error" duration="20">
    <output type="stderr">tear-down broke&#10;</output>
    <test locationUrl="java:test://com.acme.OrderTest/pay" name="pay()" status="error" duration="7">
      <output type="stdout">paying
</output>
      <output type="stderr">java.lang.IllegalStateException
	at com.acme.OrderTest.pay(OrderTest.java:12)
</output>
    </test>
    <test name="ship()" status="terminated"/>
    <test name="list()" status="passed" duration="1"/>
  </suite>
</testrun>"#,
        );
        assert_eq!(outline(&r), "OrderTest[pay():Failed, ship():Skipped, list():Passed]");
        assert_eq!(output(&r, &["OrderTest"]), ["tear-down broke"]);
        assert_eq!(output(&r, &["OrderTest", "pay()"]).len(), 3);
        assert_eq!(place(&r, &["OrderTest", "pay()"]), Some(("com/acme/OrderTest.java".into(), Some(12), true)));
    }

    #[test]
    fn a_suite_that_failed_itself_counts_and_shows() {
        let suite = r#"<suite name="s" status="error"><test name="a" status="passed"/></suite>"#;
        let r = parsed(&format!("<testrun>{suite}</testrun>"));
        assert_eq!((r.counts().passed, r.counts().failed), (1, 1));
        assert_eq!(r.rows(false, true, &Default::default()).len(), 1, "its passed test is hidden, it is not");
        let r = parsed(&format!(r#"<testrun><count name="failed" value="3"/>{suite}</testrun>"#));
        assert_eq!(r.counts().failed, 3);
    }

    #[test]
    fn a_windows_path_keeps_its_drive() {
        let r = parsed(
            r#"<testrun><test name="a" status="passed" locationUrl="file://C:\app\a.ts:3"/><test name="b" status="passed" locationUrl="file:///app/b.ts"/></testrun>"#,
        );
        assert_eq!(place(&r, &["a"]), Some(("C:/app/a.ts".into(), Some(3), false)));
        assert_eq!(place(&r, &["b"]), Some(("/app/b.ts".into(), None, false)));
    }

    #[test]
    fn a_junit_report_is_grouped_by_class() {
        let r = parsed(
            r#"<testsuites><testsuite name="com.acme.OrderTest" tests="4">
  <testcase classname="com.acme.OrderTest" name="adds" time="1,000.5"/>
  <testcase classname="com.acme.OrderTest" name="pays" time="0.25">
    <failure message="expected: &lt;1&gt; but was: &lt;2&gt;" type="AssertionError"><![CDATA[org.opentest4j.AssertionFailedError: expected: <1> but was: <2>
	at com.acme.OrderTest.pays(OrderTest.java:21)
]]></failure>
    <system-out><![CDATA[charging
]]></system-out>
  </testcase>
  <testcase classname="com.acme.OrderTest" name="ships"><error message="no port"/></testcase>
  <testcase classname="com.acme.OrderTest" name="later"><skipped message="flaky"/></testcase>
</testsuite></testsuites>"#,
        );
        assert_eq!(outline(&r), "com.acme.OrderTest[adds:Passed, pays:Failed, ships:Failed, later:Skipped]");
        assert_eq!(r.duration(r.find(&path(&["com.acme.OrderTest", "adds"])).unwrap()), Some(1_000_500.));
        let pays = output(&r, &["com.acme.OrderTest", "pays"]);
        assert_eq!((pays.len(), pays[0].as_str()), (3, "charging"), "the message is shown once");
        let place = place(&r, &["com.acme.OrderTest", "pays"]);
        assert_eq!(place, Some(("com/acme/OrderTest.java".into(), Some(21), true)));
        assert_eq!(output(&r, &["com.acme.OrderTest", "ships"]), ["no port"]);
        assert_eq!(output(&r, &["com.acme.OrderTest", "later"]), ["flaky"]);
    }

    #[test]
    fn suites_group_tests_whose_class_tells_nothing() {
        let r = parsed(
            r#"<testsuites>
      <testsuite name="cart"><testcase name="adds" classname="test" file="tests/cart.test.js" line="8"/>
        <testsuite name="empty"><testcase name="adds" status="notrun"/></testsuite></testsuite>
      <testsuite name="orders"><testcase name="orders adds" classname="orders adds"/></testsuite>
      <testcase name="top" classname="test"/></testsuites>"#,
        );
        let expected = "cart[adds:Passed, empty[adds:Skipped]], orders[orders adds:Passed], test[top:Passed]";
        assert_eq!(outline(&r), expected);
        assert_eq!(place(&r, &["cart", "adds"]), Some(("tests/cart.test.js".into(), Some(8), false)));
    }

    #[test]
    fn tests_that_share_a_name_are_all_kept() {
        let r = parsed(
            r#"<testsuite name="s"><testcase name="a"/><testcase name="a"><failure message="x"/></testcase><testcase name="a #2"/><testcase name="a"/></testsuite>"#,
        );
        assert_eq!(outline(&r), "s[a:Passed, a:Failed, a #2:Passed, a:Passed]");
    }

    #[test]
    fn what_a_suite_printed_goes_to_its_class_or_the_whole_output() {
        let suite = |name: &str, classes: &[&str]| {
            let cases: String = classes.iter().map(|c| format!(r#"<testcase classname="{c}" name="a"/>"#)).collect();
            parse(&format!(
                r#"<testsuite name="{name}">{cases}<system-out>one
two
</system-out></testsuite>"#
            ))
            .unwrap()
        };
        for report in [suite("T", &["T"]), suite("T", &["T", "U"]), suite("cart", &["T"])] {
            assert_eq!(output(&report.results, &["T"]), ["one", "two"]);
            assert!(report.output.is_empty());
        }
        assert_eq!(suite("cart", &["T", "U"]).output, ["one", "two"]);
    }

    #[test]
    fn every_failure_is_shown_and_a_message_only_once() {
        let r = parsed(
            r#"<testsuite name="s"><testcase name="a">
      <failure message="missing semicolon"/><failure message="timeout">at run (/app/timeout.js:3)</failure>
      <error message="boom">Error: boom
  at b.js:4</error></testcase></testsuite>"#,
        );
        let expected = ["missing semicolon", "timeout", "at run (/app/timeout.js:3)", "Error: boom", "  at b.js:4"];
        assert_eq!(output(&r, &["s", "a"]), expected);
    }

    #[test]
    fn output_of_any_length_is_kept() {
        let lines: Vec<String> = (0..50_000).map(|i| format!("line {i}")).collect();
        let xml = format!(
            r#"<testsuite name="s"><testcase name="a"><system-out>{}</system-out></testcase></testsuite>"#,
            lines.join("\n")
        );
        assert_eq!(output(&parsed(&xml), &["s", "a"]), lines);
    }

    #[test]
    fn control_characters_do_not_spoil_a_report() {
        let r = parsed(concat!(
            "\u{feff}\n<?xml version=\"1.0\"?><testsuite name=\"s\"><testcase name=\"a\"><system-out>",
            "\u{1b}[31mred\u{1b}[39m\u{7}</system-out>",
            "<system-err><![CDATA[\u{1b}[1mbold\u{1b}[0m &#27;]]></system-err></testcase>",
            "<testcase name=\"b\"><failure message=\"&#27;[31mexpected 1&#x1B;[0m&#0;&#10;&#9;more\"/></testcase>",
            "<testcase name=\"c\"><system-out>&#55357;&#56832; &#xD83D; &#128512;</system-out></testcase></testsuite>",
        ));
        assert_eq!(output(&r, &["s", "a"]), ["red", "bold &#27;"]);
        assert_eq!(output(&r, &["s", "b"]), ["expected 1", "\tmore"]);
        assert_eq!(output(&r, &["s", "c"]), ["\u{1f600}  \u{1f600}"]);
        for bel in ["\u{7}", "&#7;", "\u{1b}\\"] {
            let text =
                format!("before\n\u{1b}]0;build{bel}one\n\u{1b}]8;;http://example.com{bel}two\u{1b}]8;;{bel}\n3");
            let xml = format!(
                r#"<testsuite name="s"><testcase name="a"><system-out>{text}</system-out></testcase></testsuite>"#
            );
            assert_eq!(output(&parsed(&xml), &["s", "a"]), ["before", "one", "two", "3"]);
        }
    }

    #[test]
    fn other_files_are_refused() {
        for text in ["", "hello", "<testsuite><testcase", "<project/>", "<TestRun/>", "{\"tests\":1}"] {
            assert!(parse(text).is_none(), "{text}");
        }
        assert!(parse("<testsuites tests=\"0\"/>").unwrap().results.roots.is_empty());
    }
}
