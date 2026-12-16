//! Jest / Vitest / Mocha / Playwright / node:test suites and tests of JS and TS files for the
//! Structure view, found by the shape of the call (nothing is run, so generated cases show once),
//! and their placement among a language server's symbols.
use super::ParsedTree;
use super::lines::LineIndex;
use ide_core::{OutlineItem, Pos, Range, SymbolKind};
use std::collections::HashMap;
use tree_sitter::Node;

/// One `describe(..)` / `it(..)` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptTest {
    pub name: String,
    /// The modifiers as written (`.skip`, `.only.each`); the `x` prefix reads `.skip`, `f` reads `.only`.
    pub detail: Option<String>,
    pub suite: bool,
    /// The whole call.
    pub range: Range,
    /// The head identifier (`describe`, `it`).
    pub selection_range: Range,
    /// The function argument, which servers report as a symbol of its own.
    pub callback: Option<Range>,
    pub children: Vec<ScriptTest>,
}

const MODIFIERS: &[&str] = &[
    "only",
    "skip",
    "todo",
    "each",
    "for",
    "concurrent",
    "sequential",
    "failing",
    "fails",
    "fail",
    "fixme",
    "serial",
    "parallel",
    "shuffle",
    "skipIf",
    "runIf",
];
const TITLE_MAX: usize = 80;

/// A call that looks like a test, with how sure the shape makes us.
struct Candidate {
    test: ScriptTest,
    /// A function (or a call taking one) is passed, or a literal title is `todo`; any other shape is
    /// believed only in a file that has such a call.
    strong: bool,
    /// The callback's first parameter: `t` of `test("x", (t) => { t.test("y", ..) })`.
    param: Option<String>,
}

impl ParsedTree<'_> {
    /// The suites and tests of a JS / TS file, nested by the calls enclosing them.
    pub fn script_tests(&self) -> Vec<ScriptTest> {
        if !matches!(self.grammar, "javascript" | "typescript" | "tsx") {
            return Vec::new();
        }
        let lines = LineIndex::new(self.text);
        let mut found: Vec<(Candidate, usize, usize)> = Vec::new();
        let mut scopes: Vec<(usize, String)> = Vec::new();
        let mut stack = vec![self.tree.root_node()];
        while let Some(node) = stack.pop() {
            match node.kind() {
                "comment" | "string" | "regex" => continue,
                "call_expression" => {
                    let (start, end) = (node.start_byte(), node.end_byte());
                    while scopes.last().is_some_and(|s| s.0 <= start) {
                        scopes.pop();
                    }
                    let subject = scopes.last().map(|s| s.1.as_str());
                    if let Some(mut candidate) = classify(node, self.text, &lines, subject) {
                        if let Some(param) = candidate.param.take() {
                            scopes.push((end, param));
                        }
                        found.push((candidate, start, end));
                    }
                }
                _ => {}
            }
            let mut cursor = node.walk();
            let children: Vec<Node> = node.children(&mut cursor).collect();
            stack.extend(children.into_iter().rev());
        }
        let believed = found.iter().any(|(c, ..)| c.strong);
        found.retain(|(c, ..)| believed || c.strong);
        let mut parents: Vec<Option<usize>> = Vec::with_capacity(found.len());
        let mut open: Vec<usize> = Vec::new();
        for (i, &(_, start, _)) in found.iter().enumerate() {
            // Pre-order: an open call that ends before this one starts does not enclose it.
            while open.last().is_some_and(|&p| found[p].2 <= start) {
                open.pop();
            }
            parents.push(open.last().copied());
            open.push(i);
        }
        let mut flat: Vec<Option<ScriptTest>> = found.into_iter().map(|(c, ..)| Some(c.test)).collect();
        let mut roots = Vec::new();
        for i in (0..flat.len()).rev() {
            let mut test = flat[i].take().expect("each test is moved once");
            test.children.reverse();
            match parents[i] {
                Some(p) => flat[p].as_mut().expect("a parent precedes its children").children.push(test),
                None => roots.push(test),
            }
        }
        roots.reverse();
        roots
    }
}

/// `subject` is the first parameter of the innermost test callback around the call: `t.test(..)` is a subtest.
fn classify(call: Node<'_>, text: &str, lines: &LineIndex, subject: Option<&str>) -> Option<Candidate> {
    // The `it.each(table)` of `it.each(table)("x", f)` is the callee of the call that counts.
    if call.parent().is_some_and(|p| p.kind() == "call_expression" && p.child_by_field_name("function") == Some(call)) {
        return None;
    }
    // `it.each(table)` has the table as `arguments` of the call it is a callee of; a tagged
    // template table has a template string there.
    let arguments = call.child_by_field_name("arguments").filter(|a| a.kind() == "arguments")?;
    let mut names = Vec::new();
    let mut callee = call.child_by_field_name("function")?;
    let head = loop {
        match callee.kind() {
            "identifier" => {
                names.push(&text[callee.byte_range()]);
                break callee;
            }
            "member_expression" => {
                let property = callee.child_by_field_name("property").filter(|p| p.kind() == "property_identifier")?;
                names.push(&text[property.byte_range()]);
                callee = callee.child_by_field_name("object")?;
            }
            "call_expression" => callee = callee.child_by_field_name("function")?,
            _ => return None,
        }
    };
    names.reverse();
    if subject.is_some_and(|s| names.first() == Some(&s)) {
        if names.get(1) != Some(&"test") {
            return None;
        }
        names.remove(0);
    }
    let (&first, rest) = names.split_first()?;
    let (base, prefix) = match first.as_bytes().first()? {
        b'x' => (&first[1..], Some("skip")),
        b'f' => (&first[1..], Some("only")),
        _ => (first, None),
    };
    let mut suite = match base {
        "describe" | "suite" | "context" => true,
        "test" | "it" | "specify" => false,
        _ => return None,
    };
    let mut modifiers = rest;
    if base == "test" && prefix.is_none() && modifiers.first() == Some(&"describe") {
        suite = true;
        modifiers = &modifiers[1..];
    }
    if !modifiers.iter().all(|m| MODIFIERS.contains(m)) {
        return None;
    }
    let mut shown: Vec<&str> = prefix.into_iter().chain(modifiers.iter().copied()).collect();

    let mut cursor = arguments.walk();
    let args: Vec<Node> = arguments.named_children(&mut cursor).filter(|a| a.kind() != "comment").collect();
    let (&title, later) = args.split_first()?;
    for flag in option_flags(later, text) {
        if !shown.contains(&flag) {
            shown.push(flag);
        }
    }
    let detail = (!shown.is_empty()).then(|| shown.iter().map(|m| format!(".{m}")).collect::<String>());
    let skipped = shown.iter().any(|m| matches!(*m, "skip" | "todo"));

    // `describe(() => ..)` has no title: it is named by what it calls.
    let anonymous = suite && is_function(title);
    let (name, literal) = if anonymous {
        (if base == "test" { "test.describe" } else { base }.to_owned(), false)
    } else {
        title_of(title, text)
    };
    let callback = if anonymous { Some(title) } else { later.iter().find_map(|&a| callback_of(a)) };
    let handler = later.iter().any(|a| matches!(a.kind(), "identifier" | "member_expression"));
    // Mocha's `it("x")` is a pending test; Playwright's `test.skip(cond, "why")` is not a test.
    let (counts, strong) = if callback.is_some() || (literal && shown.contains(&"todo")) {
        (true, true)
    } else if literal {
        (!later.is_empty() || skipped || matches!(base, "it" | "specify"), false)
    } else {
        (!suite && handler, false)
    };
    counts.then(|| {
        let span = |n: Node| lines.range(n.start_byte(), n.end_byte());
        Candidate {
            test: ScriptTest {
                name,
                detail,
                suite,
                range: span(call),
                selection_range: span(head),
                callback: callback.map(span),
                children: Vec::new(),
            },
            strong,
            param: callback.and_then(|f| first_param(f, text)),
        }
    })
}

/// `skip`, `only` and `todo` set in a literal options object (`test("x", { skip: true }, ..)`).
fn option_flags(args: &[Node<'_>], text: &str) -> Vec<&'static str> {
    let mut flags = Vec::new();
    for object in args.iter().filter(|a| a.kind() == "object") {
        let mut cursor = object.walk();
        for pair in object.named_children(&mut cursor).filter(|c| c.kind() == "pair") {
            let (Some(key), Some(value)) = (pair.child_by_field_name("key"), pair.child_by_field_name("value")) else {
                continue;
            };
            let flag = match text[key.byte_range()].trim_matches(['"', '\'']) {
                "skip" => "skip",
                "todo" => "todo",
                "only" => "only",
                _ => continue,
            };
            if value.kind() == "true" || (flag != "only" && value.kind() == "string") {
                flags.push(flag);
            }
        }
    }
    flags
}

fn first_param(function: Node<'_>, text: &str) -> Option<String> {
    let param = match function.child_by_field_name("parameter") {
        Some(p) => p,
        None => {
            let params = function.child_by_field_name("parameters")?;
            let mut cursor = params.walk();
            let first = params.named_children(&mut cursor).find(|c| c.kind() != "comment")?;
            match first.kind() {
                "required_parameter" => first.child_by_field_name("pattern")?,
                _ => first,
            }
        }
    };
    (param.kind() == "identifier").then(|| text[param.byte_range()].to_owned())
}

fn is_function(node: Node<'_>) -> bool {
    matches!(node.kind(), "arrow_function" | "function_expression" | "function" | "generator_function")
}

/// The function passed as `node`, or as a direct argument of it (`fakeAsync(() => ..)`).
fn callback_of(node: Node<'_>) -> Option<Node<'_>> {
    if is_function(node) {
        return Some(node);
    }
    let arguments = node.child_by_field_name("arguments").filter(|_| node.kind() == "call_expression")?;
    let mut cursor = arguments.walk();
    arguments.named_children(&mut cursor).find(|n| is_function(*n))
}

/// The title and whether it is a literal; any other expression gives its source, never evaluated.
fn title_of(node: Node<'_>, text: &str) -> (String, bool) {
    let source = &text[node.byte_range()];
    let literal = match node.kind() {
        "string" => true,
        "template_string" => {
            let mut cursor = node.walk();
            let substituted = node.named_children(&mut cursor).any(|c| c.kind() == "template_substitution");
            !substituted
        }
        _ => false,
    };
    if literal {
        let quote = &source[..1];
        let inner = &source[1..];
        let title = unescape(inner.strip_suffix(quote).unwrap_or(inner));
        return (title.split_whitespace().collect::<Vec<_>>().join(" "), true);
    }
    // shortcut: no `\u` / `\x` escapes, they read as the plain letter.
    (source.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(TITLE_MAX).collect(), false)
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\n') | None => {}
            Some(other) => out.push(other),
        }
    }
    out
}

fn within(outer: Range, inner: Range) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

/// Puts the suites and tests among a server's symbols: a symbol that is a test's callback gives
/// way to its children, a symbol enclosing tests (a function registering them) keeps them
/// inside, and symbols inside a test move under the deepest test enclosing them.
pub fn merge_script_tests(items: Vec<OutlineItem>, tests: &[ScriptTest]) -> Vec<OutlineItem> {
    if tests.is_empty() {
        return items;
    }
    let mut callbacks: HashMap<Pos, Vec<Range>> = HashMap::new();
    let mut stack: Vec<&ScriptTest> = tests.iter().collect();
    while let Some(test) = stack.pop() {
        if let Some(callback) = test.callback {
            callbacks.entry(callback.start).or_default().push(callback);
        }
        stack.extend(&test.children);
    }
    place(unwrap_callbacks(items, &callbacks), tests.to_vec())
}

fn unwrap_callbacks(items: Vec<OutlineItem>, callbacks: &HashMap<Pos, Vec<Range>>) -> Vec<OutlineItem> {
    items
        .into_iter()
        .flat_map(|mut item| {
            item.children = unwrap_callbacks(std::mem::take(&mut item.children), callbacks);
            // tsserver names it `it("adds") callback`; its range is the function's.
            let is_callback = callbacks
                .get(&item.range.start)
                .is_some_and(|found| item.name.ends_with(" callback") || found.contains(&item.range));
            if is_callback { item.children } else { vec![item] }
        })
        .collect()
}

/// The range holding `inner`, among `ranges` sorted by start and not overlapping one another.
fn enclosing(ranges: &[Range], inner: Range) -> Option<usize> {
    let k = ranges.partition_point(|r| r.start <= inner.start).checked_sub(1)?;
    within(ranges[k], inner).then_some(k)
}

fn place(mut items: Vec<OutlineItem>, mut tests: Vec<ScriptTest>) -> Vec<OutlineItem> {
    if tests.is_empty() {
        return items;
    }
    items.sort_by_key(|i| i.range.start);
    tests.sort_by_key(|t| t.range.start);
    let item_ranges: Vec<Range> = items.iter().map(|i| i.range).collect();
    let mut inside: Vec<Vec<ScriptTest>> = items.iter().map(|_| Vec::new()).collect();
    let mut own = Vec::new();
    for test in tests {
        match enclosing(&item_ranges, test.range) {
            Some(k) => inside[k].push(test),
            None => own.push(test),
        }
    }
    let own_ranges: Vec<Range> = own.iter().map(|t| t.range).collect();
    let mut taken: Vec<Vec<OutlineItem>> = own.iter().map(|_| Vec::new()).collect();
    let mut out = Vec::new();
    for (mut item, nested) in items.into_iter().zip(inside) {
        if !nested.is_empty() {
            item.children = place(std::mem::take(&mut item.children), nested);
        }
        match enclosing(&own_ranges, item.range) {
            Some(j) => taken[j].push(item),
            None => out.push(item),
        }
    }
    out.extend(own.into_iter().zip(taken).map(|(test, inner)| OutlineItem {
        name: test.name,
        detail: test.detail,
        kind: if test.suite { SymbolKind::TestSuite } else { SymbolKind::Test },
        range: test.range,
        selection_range: test.selection_range,
        children: place(inner, test.children),
        visibility: None,
        implements: None,
        self_type: None,
    }));
    out.sort_by_key(|i| i.range.start);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Syntax;
    use ide_core::LanguageId;

    fn found(id: &str, src: &str) -> Vec<ScriptTest> {
        Syntax::new().with_parsed(&LanguageId::new(id), src, &|| false, |t| t.script_tests()).unwrap()
    }

    fn render(tests: &[ScriptTest]) -> String {
        fn go(tests: &[ScriptTest], depth: usize, out: &mut String) {
            for t in tests {
                let kind = if t.suite { "suite" } else { "test" };
                let detail = t.detail.as_deref().map(|d| format!(" {d}")).unwrap_or_default();
                out.push_str(&format!("{:indent$}{kind} {}{detail}\n", "", t.name, indent = depth * 2));
                go(&t.children, depth + 1, out);
            }
        }
        let mut out = String::new();
        go(tests, 0, &mut out);
        out
    }

    #[test]
    fn detects_suites_tests_and_modifiers() {
        const JSX: &str = "describe(\"ui\", () => { it(\"renders\", () => { render(<App />); }); });";
        let cases: &[(&str, &str, &str)] = &[
            (
                "typescript",
                r#"describe("Cart", () => { it("adds", () => {}); });
describe("Wishlist", () => { it("adds", () => {}); });"#,
                "suite Cart\n  test adds\nsuite Wishlist\n  test adds\n",
            ),
            (
                "javascript",
                r#"describe.only("a", () => {
  it.skip("b", f); test.todo("c"); it.concurrent.only("d", f); xit("e", f); fit("f", f);
});
xdescribe("g", () => {});
test.describe.serial("h", () => {});"#,
                "suite a .only\n  test b .skip\n  test c .todo\n  test d .concurrent.only\n\
                 \x20 test e .skip\n  test f .only\nsuite g .skip\nsuite h .serial\n",
            ),
            (
                "typescript",
                "it.each([1, 2])(\"adds %i\", (n) => {});\ndescribe.each`\n a | b\n ${1} | ${2}\n`(\"table\", () => {});",
                "test adds %i .each\nsuite table .each\n",
            ),
            (
                "typescript",
                "describe(Cart.name, () => { it(`adds ${n}`, () => {}); it('it\\'s', () => {}); });",
                "suite Cart.name\n  test `adds ${n}`\n  test it's\n",
            ),
            ("javascript", "cases.forEach((c) => it(c.name, () => {}));", "test c.name\n"),
            ("typescript", "it(name, fakeAsync(() => {}));", "test name\n"),
            (
                "javascript",
                "// it(\"a\", f)\n/* describe(\"b\", f) */\nconst s = 'it(\"c\", f)'; const t = `describe(\"d\", f)`;",
                "",
            ),
            (
                "typescript",
                r#"test.describe("Nav", () => {
  test.skip(isMobile, "reason"); test.step("s", async () => {}); test.beforeEach(async () => {});
  test("works", async ({ page }) => {}); test.describe(() => {});
});"#,
                "suite Nav\n  test works\n  suite test.describe\n",
            ),
            ("javascript", "test(\"x\"); it(\"y\"); it(\"z\", () => {});", "test y\ntest z\n"),
            ("javascript", "test(\"x\"); it(\"y\"); it.skip(\"z\"); it(name, handler);", ""),
            ("javascript", "fit(\"contain\", box);", ""),
            (
                "javascript",
                "fit(\"contain\", box); it(name, handler); it(\"real\", () => {});",
                "test contain .only\ntest name\ntest real\n",
            ),
            ("javascript", "it.todo(\"later\");", "test later .todo\n"),
            (
                "javascript",
                "describe(() => {}); test.describe.serial(() => { it(\"a\", () => {}); });",
                "suite describe\nsuite test.describe .serial\n  test a\n",
            ),
            ("javascript", "it(`a\n   b`, () => {});", "test a b\n"),
            (
                "javascript",
                "test(\"outer\", async (t) => { await t.test(\"child\", () => {}); t.test.skip(\"c2\", () => {}); t.run(\"n\", () => {}); });",
                "test outer\n  test child\n  test c2 .skip\n",
            ),
            (
                "typescript",
                "it(\"a\", { skip: true }, () => {}); it.skip(\"b\", { skip: \"why\" }, () => {});\n\
                 test(\"c\", { only: true, todo: \"x\", skip: false }, (t: T) => { t.test(\"d\", () => {}); });",
                "test a .skip\ntest b .skip\ntest c .only.todo\n  test d\n",
            ),
            ("tsx", JSX, "suite ui\n  test renders\n"),
            ("javascript", JSX, "suite ui\n  test renders\n"),
        ];
        for (id, src, expected) in cases {
            assert_eq!(render(&found(id, src)), *expected, "{id}: {src}");
        }
    }

    #[test]
    fn same_named_tests_have_distinct_targets_in_utf16() {
        let source = "const a = \"😀\"; it(\"é ✓\", () => {});\ndescribe(\"s\", () => { it(\"é ✓\", () => {}); });";
        let tests = found("typescript", source);
        assert_eq!(tests[0].name, "é ✓");
        assert_eq!(tests[0].selection_range.start, Pos::new(0, 16));
        assert_ne!(tests[0].selection_range, tests[1].children[0].selection_range);
        assert_eq!(tests[1].children[0].selection_range.start, Pos::new(1, 22));
    }

    fn rng(a: u32, b: u32) -> Range {
        Range::new(Pos::new(a, 0), Pos::new(b, 100))
    }

    fn callback_range(a: u32, b: u32) -> Range {
        Range::new(Pos::new(a, 10), Pos::new(b, 1))
    }

    fn sym(name: &str, kind: SymbolKind, range: Range, children: Vec<OutlineItem>) -> OutlineItem {
        OutlineItem {
            name: name.into(),
            detail: None,
            kind,
            range,
            selection_range: Range::point(range.start),
            children,
            visibility: None,
            implements: None,
            self_type: None,
        }
    }

    fn callback_sym(call: &str, a: u32, b: u32, children: Vec<OutlineItem>) -> OutlineItem {
        sym(&format!("{call} callback"), SymbolKind::Function, callback_range(a, b), children)
    }

    fn case(name: &str, suite: bool, a: u32, b: u32, children: Vec<ScriptTest>) -> ScriptTest {
        ScriptTest {
            name: name.into(),
            detail: None,
            suite,
            range: rng(a, b),
            selection_range: Range::point(Pos::new(a, 0)),
            callback: Some(callback_range(a, b)),
            children,
        }
    }

    fn render_items(items: &[OutlineItem]) -> String {
        fn go(items: &[OutlineItem], depth: usize, out: &mut String) {
            for i in items {
                out.push_str(&format!("{:indent$}{:?} {}\n", "", i.kind, i.name, indent = depth * 2));
                go(&i.children, depth + 1, out);
            }
        }
        let mut out = String::new();
        go(items, 0, &mut out);
        out
    }

    #[test]
    fn merge_replaces_callbacks_and_keeps_declarations() {
        let items = vec![
            sym("Store", SymbolKind::Class, rng(0, 0), vec![sym("add", SymbolKind::Method, rng(0, 0), vec![])]),
            callback_sym(
                "describe(\"Cart\")",
                2,
                8,
                vec![
                    sym("helper", SymbolKind::Function, rng(3, 3), vec![]),
                    callback_sym("it(\"adds\")", 4, 6, vec![sym("inner", SymbolKind::Function, rng(5, 5), vec![])]),
                    sym("total", SymbolKind::Constant, rng(7, 7), vec![]),
                ],
            ),
        ];
        let tests = vec![case("Cart", true, 2, 8, vec![case("adds", false, 4, 6, vec![])])];
        assert_eq!(
            render_items(&merge_script_tests(items, &tests)),
            "Class Store\n  Method add\nTestSuite Cart\n  Function helper\n  Test adds\n    Function inner\n  Constant total\n"
        );
    }

    #[test]
    fn merge_unwraps_a_callback_by_its_range_or_by_its_name_and_start() {
        let items = vec![
            sym(
                "<function>",
                SymbolKind::Function,
                callback_range(1, 3),
                vec![sym("a", SymbolKind::Function, rng(2, 2), vec![])],
            ),
            sym("it(\"x\") callback", SymbolKind::Function, Range::new(Pos::new(5, 10), Pos::new(6, 9)), vec![]),
            sym("other callback", SymbolKind::Function, callback_range(8, 9), vec![]),
        ];
        let tests = vec![case("one", false, 1, 3, vec![]), case("two", false, 5, 7, vec![])];
        assert_eq!(
            render_items(&merge_script_tests(items, &tests)),
            "Test one\n  Function a\nTest two\nFunction other callback\n"
        );
    }

    #[test]
    fn merging_thousands_of_tests_and_symbols_stays_near_linear() {
        let n = 20_000;
        let (mut items, mut tests) = (Vec::new(), Vec::new());
        for i in 0..n {
            let (a, b) = (3 * i, 3 * i + 2);
            let inner = vec![sym("x", SymbolKind::Function, rng(a + 1, a + 1), vec![]); 2];
            items.push(callback_sym("it(\"t\")", a, b, inner));
            tests.push(case("t", false, a, b, vec![]));
        }
        let started = std::time::Instant::now();
        let merged = merge_script_tests(items, &tests);
        assert_eq!(merged.len(), n as usize);
        assert!(merged.iter().all(|t| t.kind == SymbolKind::Test && t.children.len() == 2));
        // A scan of every symbol per test took minutes at this size.
        assert!(started.elapsed().as_secs() < 30);
    }

    #[test]
    fn merge_keeps_tests_of_a_wrapping_function_and_leaves_plain_outlines_alone() {
        let items = vec![sym(
            "register",
            SymbolKind::Function,
            rng(0, 10),
            vec![callback_sym("describe(\"a\")", 2, 8, vec![])],
        )];
        let tests = vec![case("a", true, 2, 8, vec![])];
        assert_eq!(render_items(&merge_script_tests(items.clone(), &tests)), "Function register\n  TestSuite a\n");
        assert_eq!(merge_script_tests(items.clone(), &[]), items);
    }
}
