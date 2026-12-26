//! Minitest / Test::Unit targets for the gutter's run icons: test classes, the modules that hold them, their
//! `def test_*` methods, Rails' `test "does x"`, and Minitest::Spec's `describe` groups with their `it` examples.
//!
//! Minitest makes a class of every group, named by the descriptions down to it (`Cart::#add`), and a method of every
//! example (`test_0001_adds an item`). The number counts the examples as they are defined, so a target whose name is
//! only known in part has one path entry: the regular expression, between slashes, over the `Class#method` names it
//! covers ([`pattern`]).

use crate::targets::{Kind, Target, indent_of};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

macro_rules! re {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).unwrap());
    };
}

/// A description as written, and the regular expression matching what it is at run time.
#[derive(Clone, Debug)]
struct Name {
    text: String,
    source: String,
}

/// The regular expression a target's path holds instead of a class and a method, as Minitest's `--name=` takes it.
pub fn pattern(path: &[String]) -> Option<&str> {
    match path {
        [one] if one.starts_with("/^") => Some(one),
        _ => None,
    }
}

/// Whether the result at `path` (`[class, method]`) is one of those `pattern` ([`pattern`]) covers.
pub fn covers(pattern: &Regex, path: &[String]) -> bool {
    path.len() == 2 && pattern.is_match(&path.join("#"))
}

pub fn regex(pattern: &str) -> Option<Regex> {
    Regex::new(pattern.strip_prefix('/')?.strip_suffix('/')?).ok()
}

/// Text as a regular expression of word characters and escapes, which neither Minitest (`/…/`) nor a shell reads
/// differently, and which Ruby matches in any locale (outside UTF-8 it reads the argument as bytes).
fn escape(text: &str) -> String {
    text.chars()
        .map(|c| match c as u32 {
            _ if c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '#') => c.to_string(),
            code if code > 0xffff => format!("\\u{{{code:x}}}"),
            code if code > 0x7f => format!("\\u{code:04x}"),
            code => format!("\\x{code:02x}"),
        })
        .collect()
}

const ANYTHING: &str = r"[\s\S]*";

// An interpolation with braces of its own (`#{list.map { … }}`) is not read.
re!(DOUBLE_QUOTED, r##"^"((?:#\{[^{}]*\}|\\.|[^"\\#]|#+(?:[^{"\\#]|\\.))+#*)""##);
re!(
    DOUBLE_QUOTED_PART,
    r"(#\{[^{}]*\}|\\(?:u\{[^}]*\}|u[\da-fA-F]{4}|x[\da-fA-F]{1,2}|[0-7]{1,3}|[a-zA-Z]))|\\(.)|([^\\#]+|#)"
);
re!(SINGLE_QUOTED, r"^'((?:\\.|[^'\\])+)'");
re!(SYMBOL, r#"^:([^\s:,(){}"']+)"#);
re!(CONSTANT, r"^(::)?((?:[A-Z]\w*::)*([A-Z]\w*))");
// `API_NAME` holds a value, whose text the group is named by.
re!(VALUE_CONSTANT, r"^[A-Z\d]+_[A-Z\d_]*$");

/// The text of a double-quoted string; interpolations and escapes such as `\t` match anything.
fn double_quoted(literal: &str) -> Option<Name> {
    let (mut text, mut source, mut fixed) = (String::new(), String::new(), String::new());
    for part in DOUBLE_QUOTED_PART.captures_iter(literal) {
        if let Some(runtime) = part.get(1) {
            text.push_str(runtime.as_str());
            source.push_str(ANYTHING);
            continue;
        }
        let known = part.get(2).or(part.get(3)).map_or("", |m| m.as_str());
        text.push_str(known);
        source.push_str(&escape(known));
        fixed.push_str(known);
    }
    // An interpolation with no word around it would match every name.
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii();
    (text == fixed || fixed.contains(word)).then_some(Name { text, source })
}

/// What may precede a class name: `Cart` inside `module Shop` is `Shop::Cart`, and after `include Shop` too.
fn namespace(modules: &[&str]) -> String {
    if modules.is_empty() {
        return r"(?:[A-Z]\w*::)*".to_owned();
    }
    let around = (1..=modules.len()).rev().map(|n| format!("{}::", modules[..n].join("::")));
    format!("(?:{})?", around.collect::<Vec<_>>().join("|"))
}

/// The value of a single-quoted Ruby string, where a backslash only escapes a quote and itself.
fn unescape_single(literal: &str) -> String {
    let mut out = String::new();
    let mut chars = literal.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(if c == '\\' { chars.next_if(|n| matches!(n, '\'' | '\\')).unwrap_or(c) } else { c });
    }
    out
}

/// Reads one description at the start of `rest`: a string, a symbol or a class, looked up in the `modules` around
/// it. Its name and its length.
fn description(rest: &str, modules: &[&str]) -> Option<(Name, usize)> {
    let literal = |text: String| Name { source: escape(&text), text };
    if let Some(m) = DOUBLE_QUOTED.captures(rest) {
        return Some((double_quoted(&m[1])?, m[0].len()));
    }
    if let Some(m) = SINGLE_QUOTED.captures(rest) {
        return Some((literal(unescape_single(&m[1])), m[0].len()));
    }
    if let Some(m) = SYMBOL.captures(rest) {
        return Some((literal(m[1].to_owned()), m[0].len()));
    }
    let m = CONSTANT.captures(rest)?;
    let continues = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '(' | '[');
    if VALUE_CONSTANT.is_match(&m[3]) || rest[m[0].len()..].starts_with(continues) {
        return None;
    }
    let around = if m.get(1).is_some() { String::new() } else { namespace(modules) };
    Some((Name { source: around + &m[2], text: m[2].to_owned() }, m[0].len()))
}

re!(GROUP, r"^\s*([A-Z][\w:]*\.)?(?:describe|context)(?:\s*\(\s*|\s+)");
re!(GROUP_NEXT, r"^\s*(?:(,\s*)|\)?\s*(?:do\b|\{))");

/// The group a line opens (`context` is a common alias of `describe`): `Some(None)` when its description is only
/// known at run time. `modules` are the modules around it, outermost first.
fn group(line: &str, modules: &[&str]) -> Option<Option<Name>> {
    let head = GROUP.captures(line)?;
    let mut rest = &line[head[0].len()..];
    if rest.is_empty() || rest.starts_with('=') {
        return None;
    }
    // `describe` is a private method: with a receiver it is another framework's (`RSpec.describe`).
    if head.get(1).is_some() {
        return Some(None);
    }
    let mut names: Vec<Name> = Vec::new();
    loop {
        let Some((name, len)) = description(rest, modules) else { return Some(None) };
        names.push(name);
        let Some(next) = GROUP_NEXT.captures(&rest[len..]) else { return Some(None) };
        rest = &rest[len + next[0].len()..];
        if next.get(1).is_none() {
            break;
        }
    }
    let join = |part: fn(&Name) -> &str| names.iter().map(part).collect::<Vec<_>>().join("::");
    Some(Some(Name { text: join(|n| &n.text), source: join(|n| &n.source) }))
}

re!(METHOD, r"^\s*def\s+(test_\w*[?!]?)");
re!(BARE_EXAMPLE, r"^\s*(?:it|specify)\s*(?:do\b|\{)");
re!(EXAMPLE, r"^\s*(it|specify|test)(?:\s*\(\s*|\s+)");
re!(EXAMPLE_NEXT, r"^\s*(?:$|[,){#]|do\b)");
re!(SPACES, r"(?:\\x20|\\x09)+");

/// A test a line declares.
enum Declared {
    /// Its description and the regular expression of its method's name.
    Named(Name),
    /// It can only run with its group (`it { … }`, `it name do`).
    Unnamed,
}

/// The example (`it "…"`, `specify "…"`) a line declares. In a group, also `def test_x` and Rails' `test "…"`, which
/// is `test_adds_an_item` as in a class, or an `it` with the minitest-spec-rails gem.
fn example(line: &str, in_group: bool) -> Option<Declared> {
    if let Some(def) = METHOD.captures(line).filter(|_| in_group) {
        return Some(Declared::Named(Name { text: def[1].to_owned(), source: escape(&def[1]) }));
    }
    if BARE_EXAMPLE.is_match(line) {
        return Some(Declared::Unnamed);
    }
    let head = EXAMPLE.captures(line)?;
    let rest = &line[head[0].len()..];
    if rest.is_empty() || rest.starts_with('=') || (&head[1] == "test" && !in_group) {
        return None;
    }
    let named = description(rest, &[]).filter(|(_, len)| EXAMPLE_NEXT.is_match(&rest[*len..]));
    let Some((name, _)) = named else { return Some(Declared::Unnamed) };
    let source = if &head[1] == "test" {
        format!(r"test_(?:\d+_)?{}", SPACES.replace_all(&name.source, r"[\s_]+"))
    } else {
        format!(r"test_\d+_{}", name.source)
    };
    Some(Declared::Named(Name { text: name.text, source }))
}

re!(RAILS_TEST, r"^\s*test\s*\(?\s*");
re!(RAILS_BLOCK, r#"["']\s*\)?\s*(?:do\b|\{)"#);

/// The description of a Rails `test "…"` in a test class; unnamed when all of it is only known at run time.
fn rails_test(line: &str) -> Option<Declared> {
    let head = RAILS_TEST.find(line)?;
    let rest = &line[head.end()..];
    if !rest.starts_with(['"', '\'']) {
        return None;
    }
    match description(rest, &[]) {
        Some((name, _)) => Some(Declared::Named(name)),
        None => RAILS_BLOCK.is_match(line).then_some(Declared::Unnamed),
    }
}

re!(WILDCARDS, r"\[\\s\\S\]\*(?:(?:\\x20|\\x09)*\[\\s\\S\]\*)+");

/// The pattern of a Rails `test "adds an item"` of a test class: `test_adds_an_item`, or `test_0001_adds an item`
/// with the minitest-spec-rails gem. The number has a leading zero, so that `test "page"` isn't taken for
/// `test "2024 page"`.
fn rails_pattern(class: &str, source: &str) -> String {
    // Several wildcards in a row are slow to fail.
    let name = WILDCARDS.replace_all(source, regex::NoExpand(ANYTHING));
    // An empty value leaves one `_` for the white space on both sides of it.
    let method = SPACES.replace_all(&name, "_").replace(&format!("_{ANYTHING}_"), &format!("_(?:{ANYTHING}_)?"));
    format!(r"/^{class}#test_(?:{method}|0\d{{3}}_{name})$/")
}

/// The pattern of the examples of groups and of the groups inside them.
fn group_pattern(groups: &[String]) -> String {
    let names = if let [one] = groups { one.clone() } else { format!("(?:{})", groups.join("|")) };
    format!("/^{names}(?:::.+)?#test_/")
}

// Strings and comments come first: a heredoc named in them is none.
re!(
    HEREDOC,
    r#""(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\s#.*|<<(?:[~-](?:"([A-Za-z_]\w*)"|'([A-Za-z_]\w*)'|`([A-Za-z_]\w*)`|([A-Za-z_]\w*))|(?:"([A-Z_][A-Z\d_]*)"|'([A-Z_][A-Z\d_]*)'|`([A-Z_][A-Z\d_]*)`|([A-Z_][A-Z\d_]*)\b))"#
);

/// The lines of heredoc texts, whose indentation says nothing about the blocks around them.
fn heredoc_lines(lines: &[&str]) -> HashSet<usize> {
    let mut inside = HashSet::new();
    let last: HashMap<&str, usize> = lines.iter().enumerate().map(|(i, l)| (l.trim(), i)).collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.contains("<<") && !line.trim_start().starts_with('#') {
            for m in HEREDOC.captures_iter(line) {
                let Some(id) = m.iter().skip(1).flatten().next().map(|id| id.as_str()) else { continue };
                // No terminator below: a shift or an append (`list <<ITEM`).
                if last.get(id).is_none_or(|&end| end <= i) {
                    continue;
                }
                loop {
                    i += 1;
                    inside.insert(i);
                    if lines[i].trim() == id {
                        break;
                    }
                }
            }
        }
        i += 1;
    }
    inside
}

re!(DECLARATION, r"^\s*(class|module)\s+([A-Z]\w*(?:::[A-Z]\w*)*)(?:\s*<\s*([\w:]+))?");

/// A class that holds tests: by its superclass or its name.
fn is_test_class(name: &str, superclass: &str) -> bool {
    let last = name.rsplit("::").next().unwrap_or(name);
    ["Test", "TestCase", "Spec"].iter().any(|s| superclass.ends_with(s))
        || ["Test", "Tests", "TestCase", "TestsCase"].iter().any(|s| last.ends_with(s))
}

struct Frame {
    indent: usize,
    /// The class or module; empty for a group, which is no namespace for the constants declared inside it.
    name: String,
    test: bool,
    has_tests: bool,
    /// A `describe` group: its full name, `None` inside when it is only known at run time.
    group: Option<Option<Name>>,
    /// A test class with examples: the names they run under.
    specs: Option<Vec<String>>,
    /// The frame's own target.
    target: Option<usize>,
}

fn full_name(frames: &[Frame]) -> String {
    let named = frames.iter().filter(|f| f.group.is_none());
    named.map(|f| f.name.as_str()).collect::<Vec<_>>().join("::")
}

/// The targets of a Minitest file. Blocks are told apart by their indentation.
pub fn targets(text: &str) -> Vec<Target> {
    let lines: Vec<&str> = text.lines().collect();
    let heredocs = heredoc_lines(&lines);
    let mut frames: Vec<Frame> = Vec::new();
    // A suite is kept once its frame closes with tests in it.
    let mut out: Vec<(Target, bool)> = Vec::new();
    let close = |frame: Frame, out: &mut Vec<(Target, bool)>| {
        let Some(at) = frame.target else { return };
        out[at].1 = frame.has_tests;
        if let Some(specs) = frame.specs {
            out[at].0.path = vec![group_pattern(&specs)];
        }
    };
    for (row, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') || heredocs.contains(&row) {
            continue;
        }
        let indent = indent_of(line);
        while let Some(frame) = frames.pop_if(|f| f.indent >= indent) {
            close(frame, &mut out);
        }
        let row = row as u32;
        let target = |kind, name: String, path| Target { row, kind, name, path };
        if let Some(d) = DECLARATION.captures(line) {
            let test = &d[1] == "class" && is_test_class(&d[2], d.get(3).map_or("", |s| s.as_str()));
            let at = Some(out.len());
            let name = d[2].to_owned();
            frames.push(Frame { indent, name, test, has_tests: false, group: None, specs: None, target: at });
            let full = full_name(&frames);
            out.push((target(Kind::Suite, full.clone(), vec![full]), false));
            continue;
        }
        let full = full_name(&frames);
        let modules: Vec<&str> =
            frames.iter().filter(|f| f.group.is_none() && !f.test).map(|f| f.name.as_str()).collect();
        if let Some(mut name) = group(line, &modules) {
            if let (Some(n), Some(owner)) = (&mut name, frames.last_mut()) {
                match &owner.group {
                    Some(Some(outer)) => {
                        n.text = format!("{}::{}", outer.text, n.text);
                        n.source = format!("{}::{}", outer.source, n.source);
                    }
                    Some(None) => name = None,
                    None if owner.test => {
                        // Minitest before 5.25.2 leaves the class out of the name.
                        owner.specs.get_or_insert_with(|| vec![full.clone()]).push(n.source.clone());
                        n.text = format!("{full}::{}", n.text);
                        n.source = format!("(?:{full}::)?{}", n.source);
                    }
                    None => {}
                }
            }
            let at = name.as_ref().map(|n| {
                out.push((
                    target(Kind::Suite, n.text.clone(), vec![group_pattern(std::slice::from_ref(&n.source))]),
                    false,
                ));
                out.len() - 1
            });
            let group = Some(name);
            frames.push(Frame {
                indent,
                name: String::new(),
                test: false,
                has_tests: false,
                group,
                specs: None,
                target: at,
            });
            continue;
        }
        let Some(owner) = frames.last() else { continue };
        let holder = match &owner.group {
            Some(name) => name.clone(),
            None => owner.test.then(|| Name { text: full.clone(), source: full.clone() }),
        };
        let (in_group, in_class) = (owner.group.is_some(), owner.test);
        if let Some(holder) = &holder
            && let Some(example) = example(line, in_group)
        {
            // The names of groups leave out the modules around them, so those can't run the examples.
            let class = frames.iter().rposition(|f| f.test);
            for (at, f) in frames.iter_mut().enumerate() {
                f.has_tests |= f.group.is_some() || class.is_some_and(|c| at <= c);
            }
            if let Some(c) = class {
                let name = full_name(&frames[..=c]);
                frames[c].specs.get_or_insert_with(|| vec![name]);
            }
            if let Declared::Named(e) = example {
                let path = vec![format!("/^{}#{}$/", holder.source, e.source)];
                out.push((target(Kind::Test, format!("{}#{}", holder.text, e.text), path), true));
            }
            continue;
        }
        if !in_class {
            continue;
        }
        let test = rails_test(line);
        let method = METHOD.captures(line).map(|m| m[1].to_owned()).filter(|m| m != "test_");
        if test.is_none() && method.is_none() {
            continue;
        }
        frames.iter_mut().for_each(|f| f.has_tests |= f.group.is_none());
        match (test, method) {
            (Some(Declared::Named(name)), _) => {
                let words = name.text.split(char::is_whitespace).filter(|w| !w.is_empty());
                let shown = format!("{full}#test_{}", words.collect::<Vec<_>>().join("_"));
                out.push((target(Kind::Test, shown, vec![rails_pattern(&full, &name.source)]), true));
            }
            (None, Some(m)) => out.push((target(Kind::Test, format!("{full}#{m}"), vec![full, m]), true)),
            _ => {}
        }
    }
    while let Some(frame) = frames.pop() {
        close(frame, &mut out);
    }
    // A class or module that holds no tests is noise.
    out.into_iter().filter(|(_, keep)| *keep).map(|(t, _)| t).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r##"require "minitest/autorun"

module Shop
  describe Cart do
    before { @cart = Cart.new }

    it "starts empty" do
      _(@cart).must_be_empty
    end

    describe "#add" do
      it("adds an item (once)") { _(@cart.add(1).size).must_equal 1 }
      specify 'keeps the "last" one' do
      end
      it "is pending"
    end

    describe :total, "with a discount" do
      it "costs $5 / month" do
      end
    end
  end
end

class OrderTest < Minitest::Spec
  it "ships" do
  end

  describe "paid" do
    it "sends a receipt" do
    end
  end
end
"##;

    fn names(src: &str) -> Vec<String> {
        targets(src).into_iter().map(|t| t.name).collect()
    }

    fn filter(src: &str, name: &str) -> String {
        let found = targets(src).into_iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no target {name}"));
        pattern(&found.path).unwrap().to_owned()
    }

    /// The `Class#method` names of `tests` the target `name` selects.
    fn selects<'a>(src: &str, name: &str, tests: &[&'a str]) -> Vec<&'a str> {
        let re = regex(&filter(src, name)).unwrap();
        let path = |t: &str| t.splitn(2, '#').map(str::to_owned).collect::<Vec<_>>();
        tests.iter().copied().filter(|t| covers(&re, &path(t))).collect()
    }

    #[test]
    fn groups_and_their_examples_are_found() {
        let found: Vec<(Kind, String, u32)> = targets(SRC).into_iter().map(|t| (t.kind, t.name, t.row + 1)).collect();
        let expected = [
            (Kind::Suite, "Cart", 4),
            (Kind::Test, "Cart#starts empty", 7),
            (Kind::Suite, "Cart::#add", 11),
            (Kind::Test, "Cart::#add#adds an item (once)", 12),
            (Kind::Test, "Cart::#add#keeps the \"last\" one", 13),
            (Kind::Test, "Cart::#add#is pending", 15),
            (Kind::Suite, "Cart::total::with a discount", 18),
            (Kind::Test, "Cart::total::with a discount#costs $5 / month", 19),
            (Kind::Suite, "OrderTest", 25),
            (Kind::Test, "OrderTest#ships", 26),
            (Kind::Suite, "OrderTest::paid", 29),
            (Kind::Test, "OrderTest::paid#sends a receipt", 30),
        ];
        assert_eq!(found, expected.map(|(k, n, r)| (k, n.to_owned(), r)));
    }

    #[test]
    fn an_example_runs_by_its_numbered_method_and_a_group_with_the_groups_inside_it() {
        assert_eq!(filter(SRC, "Cart#starts empty"), r"/^(?:Shop::)?Cart#test_\d+_starts\x20empty$/");
        let tests =
            ["Shop::Cart#test_0001_starts empty", "Cart#test_0012_starts empty", "Cart#test_0001_starts empty too"];
        assert_eq!(selects(SRC, "Cart#starts empty", &tests), tests[..2]);
        let tests =
            ["Shop::Cart#test_0001_a", "Shop::Cart::#add#test_0001_b", "Shop::Cartoon#test_0001_c", "Basket#test_x"];
        // The class of a result ends at its method, whatever `#` its description has.
        let re = regex(&filter(SRC, "Cart")).unwrap();
        assert!(covers(&re, &["Shop::Cart::#add".into(), "test_0001_b".into()]));
        assert_eq!(tests.iter().filter(|t| re.is_match(t)).count(), 2);
        assert_eq!(filter(SRC, "OrderTest"), "/^(?:OrderTest|paid)(?:::.+)?#test_/");
        let tests = ["OrderTest::paid#test_0001_sends a receipt", "paid#test_0001_sends a receipt"];
        assert_eq!(selects(SRC, "OrderTest::paid#sends a receipt", &tests), tests);
    }

    #[test]
    fn what_has_no_known_name_is_left_out() {
        for src in [
            "describe klass do\n  it \"a\" do\n  end\n  describe \"b\" do\n    it \"c\" do\n    end\n  end\nend\n",
            "RSpec.describe Cart do\n  describe \"b\" do\n    it \"c\" do\n    end\n  end\nend\n",
            "describe \"#{k}\" do\n  it \"b\" do\n  end\nend\n",
            "describe API_NAME do\n  it \"b\" do\n  end\nend\n",
            "describe Cart.new do\n  it \"b\" do\n  end\nend\n",
            "describe \"a\", js: true do\n  it \"b\" do\n  end\nend\n",
            "it \"a\" do\nend\nclass Plain\n  it \"b\" do\n  end\nend\n",
            "describe \"empty\" do\n  let(:a) { 1 }\nend\n",
        ] {
            assert_eq!(names(src), Vec::<String>::new(), "{src}");
        }
        // Such an example runs with its group.
        assert_eq!(
            names("describe \"a\" do\n  it name do\n  end\n  it \"x\" + y do\n  end\n  it { ok }\nend\n"),
            ["a"]
        );
        let stalled = format!("describe \"{}\ndescribe \"ok\" do\n  it \"a\" do\n  end\nend\n", "#{a}\\d".repeat(5000));
        assert_eq!(names(&stalled), ["ok", "ok#a"]);
    }

    #[test]
    fn a_class_is_looked_up_in_the_modules_around_its_group() {
        let src = |class: &str| {
            format!(
                "module A\n  module B\n    describe {class} do\n      it \"x\" do\n      end\n    end\n  end\nend\n"
            )
        };
        let tests = ["A::B::Cart#test_0001_x", "A::Cart#test_0001_x", "Cart#test_0001_x", "Admin::Cart#test_0001_x"];
        assert_eq!(selects(&src("Cart"), "Cart", &tests), tests[..3]);
        assert_eq!(selects(&src("::Cart"), "Cart", &tests), tests[2..3]);
    }

    #[test]
    fn interpolation_and_escapes_match_what_they_are_at_run_time() {
        let src = "describe \"v#{VERSION[\"x\"]}\" do\n  it \"adds #{n} \\\"items\\\" #1\" do\n  end\nend\n";
        assert_eq!(names(src)[1], "v#{VERSION[\"x\"]}#adds #{n} \"items\" #1");
        let tests = ["v2#test_0003_adds 7 \"items\" #1", "v2#test_0003_adds 7"];
        assert_eq!(selects(src, &names(src)[1], &tests), tests[..1]);
        let src = "describe \"é\" do\n  it \"ж 🎉!\" do\n  end\nend\n";
        assert_eq!(selects(src, "é#ж 🎉!", &["é#test_0001_ж 🎉!", "é#test_0001_ж !"]).len(), 1);
    }

    #[test]
    fn rails_tests_run_by_an_exact_pattern_whatever_their_punctuation() {
        let of = |test: &str| {
            let src = format!("class TopTest < ActiveSupport::TestCase\n  test {test} do\n  end\nend\n");
            let test = targets(&src).into_iter().find(|t| t.kind == Kind::Test).unwrap();
            pattern(&test.path).unwrap().to_owned()
        };
        assert_eq!(
            of("\"returns 404 (not found)\""),
            r"/^TopTest#test_(?:returns_404_\x28not_found\x29|0\d{3}_returns\x20404\x20\x28not\x20found\x29)$/"
        );
        assert_eq!(of("\"GET /users/1\""), r"/^TopTest#test_(?:GET_\x2fusers\x2f1|0\d{3}_GET\x20\x2fusers\x2f1)$/");
        assert_eq!(of(r"'it\'s'"), r"/^TopTest#test_(?:it\x27s|0\d{3}_it\x27s)$/");
        assert_eq!(of(r#"'a \"b'"#), r"/^TopTest#test_(?:a_\x5c\x22b|0\d{3}_a\x20\x5c\x22b)$/");
        let adds = regex(&of("\"adds #{n} items\"")).unwrap();
        for (name, matches) in [
            ("TopTest#test_adds_3_items", true),
            ("TopTest#test_0002_adds 3 items", true),
            ("TopTest#test_adds_items", true),
            ("TopTest#test_drops_3_items", false),
            ("TopTest#test_adds_subitems", false),
        ] {
            assert_eq!(adds.is_match(name), matches, "{name}");
        }
        assert_eq!(of("\"#{a} #{b} #{c} #{d}#{e} ok\""), r"/^TopTest#test_(?:[\s\S]*_ok|0\d{3}_[\s\S]*\x20ok)$/");
        // A name only known at run time runs with its class.
        assert_eq!(names("class TopTest < ActiveSupport::TestCase\n  test \"#{name}\" do\n  end\nend\n"), ["TopTest"]);
    }

    #[test]
    fn heredoc_text_does_not_end_a_group() {
        let src = |open: &str, end: &str| {
            format!(
                "describe \"a\" do\n  it \"b\" do\n    x = {open}\ntext\ndescribe \"text\" do\n  it \"text\" do\n{end}\n  end\n  it \"c\" do\n  end\nend\n"
            )
        };
        for (open, end) in [("<<~EOS", "    EOS"), ("f(<<-'eos', 1)", "eos"), ("<<EOS", "EOS")] {
            assert_eq!(names(&src(open, end)), ["a", "a#b", "a#c"], "{open}");
        }
        let two = "describe \"a\" do\n  it \"b\" do\n    f(<<~A, <<~B)\nx\nA\ny\nB\n    @l <<ITEM\n  end\n  it \"c\" do\n  end\nend\n";
        assert_eq!(names(two), ["a", "a#b", "a#c"]);
    }

    #[test]
    fn classes_and_groups_keep_their_own_names() {
        let class = "  class ATest < Minitest::Test\n    def test_a\n    end\n  end\n";
        let src = format!("module M\n  describe \"g\" do\n    it \"x\" do\n    end\n  end\n{class}end\n");
        assert_eq!(names(&src), ["M", "g", "g#x", "M::ATest", "M::ATest#test_a"]);
        let src = "class HostTest < ActiveSupport::TestCase\n  test \"top\" do\n  end\n  describe \"images\" do\n    test \"lists  all (x)\" do\n    end\n    def test_one?\n    end\n  end\nend\n";
        assert_eq!(
            names(src),
            [
                "HostTest",
                "HostTest#test_top",
                "HostTest::images",
                "HostTest::images#lists  all (x)",
                "HostTest::images#test_one?"
            ]
        );
        let tests = [
            "HostTest::images#test_lists_all_(x)",
            "images#test_lists_all_(x)",
            "HostTest::images#test_0001_lists  all (x)",
            "HostTest#test_lists_all_(x)",
        ];
        assert_eq!(selects(src, "HostTest::images#lists  all (x)", &tests), tests[..3]);
    }
}

#[cfg(test)]
mod rails_tests {
    use super::*;

    fn pattern(literal: &str) -> String {
        match rails_test(&format!("  test {literal} do")) {
            Some(Declared::Named(name)) => rails_pattern("TopTest", &name.source).trim_matches('/').to_owned(),
            _ => panic!("{literal} has no name"),
        }
    }

    fn matches(literal: &str, name: &str) -> bool {
        Regex::new(&pattern(literal)).unwrap().is_match(name)
    }

    #[test]
    fn a_test_has_the_name_rails_or_the_spec_gem_gives_it() {
        assert_eq!(
            pattern(r#""returns 404 (not found)""#),
            r"^TopTest#test_(?:returns_404_\x28not_found\x29|0\d{3}_returns\x20404\x20\x28not\x20found\x29)$"
        );
        assert_eq!(
            pattern(r#""says \"hi\" \\ bye""#),
            r"^TopTest#test_(?:says_\x22hi\x22_\x5c_bye|0\d{3}_says\x20\x22hi\x22\x20\x5c\x20bye)$"
        );
        assert_eq!(pattern(r"'it\'s'"), r"^TopTest#test_(?:it\x27s|0\d{3}_it\x27s)$");
        assert_eq!(pattern(r#"'a \"b'"#), r"^TopTest#test_(?:a_\x5c\x22b|0\d{3}_a\x20\x5c\x22b)$");
        assert_eq!(pattern(r#""<=>""#), r"^TopTest#test_(?:\x3c\x3d\x3e|0\d{3}_\x3c\x3d\x3e)$");
        assert!(matches(r#""page""#, "TopTest#test_0003_page"));
        assert!(!matches(r#""page""#, "TopTest#test_2024_page"));
        assert!(matches("\"party 🎉\"", "TopTest#test_party_🎉"));
        assert!(!matches("\"party 🎉\"", "TopTest#test_party_🚀"));
    }

    #[test]
    fn an_interpolated_value_matches_whatever_it_is_at_run_time() {
        let adds = r##""adds #{n} items""##;
        assert_eq!(pattern(adds), r"^TopTest#test_(?:adds_(?:[\s\S]*_)?items|0\d{3}_adds\x20[\s\S]*\x20items)$");
        for name in ["test_adds_3_items", "test_0002_adds 3 items", "test_adds_items"] {
            assert!(matches(adds, &format!("TopTest#{name}")), "{name}");
        }
        for name in ["TopTest#test_drops_3_items", "OtherTest#test_adds_3_items", "TopTest#test_adds_subitems"] {
            assert!(!matches(adds, name), "{name}");
        }
        assert!(matches(r##""#{a} #{b}#{c} adds""##, "TopTest#test_1_23_adds"));
        assert!(matches(r##""in #{h["a"]}: ok""##, "TopTest#test_in_b:_ok"));
        // Only double quotes interpolate.
        assert!(!matches("'adds #{n} items'", "TopTest#test_adds_3_items"));
        assert!(matches("'adds #{n} items'", "TopTest#test_adds_#{n}_items"));
        // Several values in a row are one wildcard.
        assert_eq!(pattern(r##""#{a} #{b} #{c} #{d}#{e} ok""##), r"^TopTest#test_(?:[\s\S]*_ok|0\d{3}_[\s\S]*\x20ok)$");
    }

    #[test]
    fn a_name_only_known_at_run_time_and_other_code() {
        for name in [r##""#{name}""##, r##""#{a} #{b}""##, r##""adds #{list.map { |x| x }}""##] {
            assert!(matches!(rails_test(&format!("  test {name} do")), Some(Declared::Unnamed)), "{name}");
        }
        for line in ["  test = \"x\"", "  tests \"x\" do", "  test name do", "  test \"open", "  # test \"x\" do"] {
            assert!(rails_test(line).is_none(), "{line}");
        }
        assert!(matches(r##""item #1""##, "TopTest#test_item_#1"));
    }
}
