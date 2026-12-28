use super::{by_text, by_tree, complete, scan};
use crate::actions::Sel;

/// The text after `f` at the caret `|` of `marked`, with the caret in it.
fn run(
    f: impl Fn(&str, usize, &str, &str) -> Option<super::Done>,
    language: &str,
    unit: usize,
    marked: &str,
) -> String {
    let (at, text) = (marked.find('|').unwrap(), marked.replacen('|', "", 1));
    let Some((mut text, caret)) = f(&text, at, language, &" ".repeat(unit)) else { return "none".into() };
    text.insert(caret, '|');
    text
}

fn check(language: &str, unit: usize, cases: &[(&str, &str)]) {
    for (before, after) in cases {
        assert_eq!(run(by_text, language, unit, before), *after, "{language}: {before}");
    }
}

fn check_tree(language: &str, unit: usize, cases: &[(&str, &str)]) {
    for (before, after) in cases {
        assert_eq!(run(by_tree, language, unit, before), *after, "{language}: {before}");
    }
}

/// As `check`, with the blank line the caret goes to shown as `<new>`.
fn check_new(language: &str, cases: &[(&str, &str)]) {
    for (before, after) in cases {
        let done = run(by_text, language, 2, before);
        let at = done.find('|').unwrap();
        let line = done[..at].rfind('\n').map_or(0, |i| i + 1)..done[at..].find('\n').map_or(done.len(), |i| at + i);
        let shown = match done[line.clone()].trim() {
            "|" => format!("{}<new>{}", &done[..line.start], &done[line.end..]),
            _ => done.replacen('|', "", 1),
        };
        assert_eq!(shown, *after, "{language}: {before}");
    }
}

#[test]
fn a_statement_that_goes_on_below_gets_only_a_new_line() {
    check_new(
        "typescript",
        &[
            ("const same = isEqual(|\n  a,\n  b,\n);", "const same = isEqual(\n<new>\n  a,\n  b,\n);"),
            ("foo(\n  a|\n);", "foo(\n  a\n<new>\n);"),
            ("const x = ok|\n  ? 1\n  : 2;", "const x = ok\n<new>\n  ? 1\n  : 2;"),
            ("const x = items|\n  .map(f);", "const x = items\n<new>\n  .map(f);"),
            ("if (a &&|\n  b) {\n  c();\n}", "if (a &&\n<new>\n  b) {\n  c();\n}"),
            ("run(() => { a();|\n  b();\n});", "run(() => { a();\n<new>\n  b();\n});"),
            ("x = a &&|\n  (b || c);", "x = a &&\n<new>\n  (b || c);"),
        ],
    );
    check_new(
        "python",
        &[
            ("def f(self, a,|\n      b=1):\n  pass\n", "def f(self, a,\n<new>\n      b=1):\n  pass\n"),
            ("x = f(a|\n      , b)\n", "x = f(a\n<new>\n      , b)\n"),
        ],
    );
    check_new(
        "php",
        &[
            ("<?php\n$a = array(|\n  1,\n  2\n);", "<?php\n$a = array(\n<new>\n  1,\n  2\n);"),
            ("<?php\nclass A|\n{\n}", "<?php\nclass A\n<new>\n{\n}"),
            ("<?php\n$a = $b|\n  ->c();", "<?php\n$a = $b\n<new>\n  ->c();"),
        ],
    );
    check_new(
        "typescriptreact",
        &[
            ("const a = (\n  <p>\n    <b>x</b>|\n  </p>\n);", "const a = (\n  <p>\n    <b>x</b>\n<new>\n  </p>\n);"),
            ("<p\n  id=\"a\"|\n  title=\"b\"\n/>;", "<p\n  id=\"a\"\n<new>\n  title=\"b\"\n/>;"),
            ("const a = (\n  <b>x</b>|\n);", "const a = (\n  <b>x</b>\n<new>\n);"),
        ],
    );
}

#[test]
fn a_statement_that_ends_on_the_line_is_finished() {
    check_new(
        "typescript",
        &[
            ("foo(a|\nbar();", "foo(a);\n<new>\nbar();"),
            ("run(() => {\n  foo(a|\n});", "run(() => {\n  foo(a);\n<new>\n});"),
            ("{\n  foo()|\n  bar();\n}", "{\n  foo();\n<new>\n  bar();\n}"),
            ("foo()|\n(a || b).c();", "foo();\n<new>\n(a || b).c();"),
            ("class A {\n  x = 1|\n  y = 2;\n}", "class A {\n  x = 1;\n<new>\n  y = 2;\n}"),
            ("interface A {\n  x: 1|\n  y: 2;\n}", "interface A {\n  x: 1;\n<new>\n  y: 2;\n}"),
            ("const a = [\n  1|\n];", "const a = [\n  1,\n<new>\n];"),
            ("if (a)\n  foo()|\nelse\n  bar();", "if (a)\n  foo();\n<new>\nelse\n  bar();"),
            ("do\n  foo()|\nwhile (x);", "do\n  foo();\n<new>\nwhile (x);"),
            ("if (a)|\nfoo();", "if (a) {\n<new>\n}\nfoo();"),
        ],
    );
    check_new("typescriptreact", &[("const a = <b>x</b>|\nfoo();", "const a = <b>x</b>;\n<new>\nfoo();")]);
    check_new(
        "python",
        &[
            ("x = [\n  \"a\"|\n  \"b\",\n]", "x = [\n  \"a\",\n<new>\n  \"b\",\n]"),
            ("d = {\n  \"a\"|\n  \"b\": 1,\n}", "d = {\n  \"a\": \n  \"b\": 1,\n}"),
            ("x = [\n  a|\n  *rest,\n]", "x = [\n  a,\n<new>\n  *rest,\n]"),
            ("def f(a|\n  pass\n", "def f(a):\n<new>\n  pass\n"),
        ],
    );
    check_new(
        "php",
        &[
            ("<?php\nfoo($a|\nbar();", "<?php\nfoo($a);\n<new>\nbar();"),
            (
                "<?php\nclass A {\n  private $a|\n\n  /** b */\n  private $b;\n}",
                "<?php\nclass A {\n  private $a;\n<new>\n\n  /** b */\n  private $b;\n}",
            ),
            ("<?php\ndeclare(strict_types=1)|\n\nuse A\\B;", "<?php\ndeclare(strict_types=1);\n<new>\n\nuse A\\B;"),
            ("<?php\n$a = 1|\n$b = 2;", "<?php\n$a = 1;\n<new>\n$b = 2;"),
        ],
    );
}

#[test]
fn the_line_after_a_finished_chain_is_indented_as_its_statement() {
    let java = [
        (
            "class A {\n    void f() {\n        String a = \"1\"|\n        g();\n    }\n}\n",
            "class A {\n    void f() {\n        String a = \"1\";\n        |\n        g();\n    }\n}\n",
        ),
        (
            "class A {\n    void f() {\n        a\n                .b()|\n    }\n}\n",
            "class A {\n    void f() {\n        a\n                .b();\n        |\n    }\n}\n",
        ),
    ];
    check("java", 4, &java);
}

#[test]
fn comments_and_languages_without_semicolons() {
    check("java", 4, &[("int a = 1| // one", "int a = 1; // one\n|")]);
    check("ruby", 2, &[("if x > 0|", "if x > 0\n  |")]);
    check("scala", 4, &[("val a = 1|", "val a = 1\n|")]);
    check("kotlin", 4, &[("if (x)| // c", "if (x) { // c\n    |\n}")]);
    check("gdscript", 4, &[("func test() -> void|", "func test() -> void:\n    |")]);
    assert_eq!(run(by_text, "java", 4, "a\n  |\n"), "none");
}

#[test]
fn a_header_closes_its_brackets_before_the_brace() {
    check(
        "java",
        4,
        &[
            (
                "        if (Strings.isBlank(name) {|\n            return name;\n        }\n",
                "        if (Strings.isBlank(name)) {\n            |\n            return name;\n        }\n",
            ),
            ("    } else if (foo(x) {|\n", "    } else if (foo(x)) {\n        |\n"),
            ("    if (x) {|\n", "    if (x) {\n        |\n"),
            ("list.forEach(x -> {|", "list.forEach(x -> {\n    |"),
        ],
    );
    check(
        "typescript",
        2,
        &[
            ("    if (arr[0 {|\n", "    if (arr[0]) {\n      |\n"),
            ("foo({|", "foo({\n  |"),
            ("foo(a, {|", "foo(a, {\n  |"),
            ("items.map((x) => {|", "items.map((x) => {\n  |"),
            ("if (items.some(x => {|", "if (items.some(x => {\n  |"),
        ],
    );
}

#[test]
fn heads_get_their_block() {
    let heads = [
        ("php", "foreach ($xs as $x)", "", "}"),
        ("php", "foreach ($map as $k => $v)", "", "}"),
        ("php", "elseif ($x)", "", "}"),
        ("csharp", "foreach (var x in xs)", "", "}"),
        ("c", "struct S", "", "};"),
        ("c", "typedef struct Node", "", "};"),
        ("c", "union U", "", "};"),
        ("c", "enum Color", "", "};"),
        ("cpp", "class A", "", "};"),
        ("cpp", "class B : public A", "", "};"),
        ("cpp", "enum class E : int", "", "};"),
        ("cpp", "template <typename T> class Box", "", "};"),
        ("cpp", "if (x)", "", "}"),
        ("cpp", "namespace n", "", "}"),
        ("go", "func f", "()", "}"),
        ("go", "func f(x int)", "", "}"),
        ("rust", "fn f", "()", "}"),
        ("rust", "pub async fn load<T>", "()", "}"),
        ("kotlin", "fun f", "()", "}"),
        ("kotlin", "private suspend fun load", "()", "}"),
        ("javascript", "function f", "()", "}"),
    ];
    for (language, head, params, end) in heads {
        let done = run(by_text, language, 4, &format!("{head}|"));
        assert_eq!(done, format!("{head}{params} {{\n    |\n{end}"), "{language}: {head}");
    }
    check("php", 4, &[("foreach|", "foreach (|) {\n}")]);
    check("java", 4, &[("    } else if|\n", "    } else if (|) {\n    }\n")]);
}

#[test]
fn arrows_objects_and_calls() {
    check(
        "typescript",
        2,
        &[
            ("const f = (x: number) =>|", "const f = (x: number) => {\n  |\n};"),
            ("  items.map((x) =>|", "  items.map((x) => {\n    |\n  });"),
            ("const obj = { name: \"Ada\"|", "const obj = { name: \"Ada\" };\n|"),
            ("foo(a, bar(2|", "foo(a, bar(2));\n|"),
            ("call(a,|", "call(a,\n|"),
            ("if (x) {\n  foo|\n}", "if (x) {\n  foo;\n  |\n}"),
        ],
    );
}

#[test]
fn python_headers() {
    let heads = [
        "async def fetch(url)",
        "with open(path) as f",
        "except ValueError",
        "case 1",
        "match command",
        "try",
        "async for x in xs",
    ];
    for head in heads {
        assert_eq!(run(by_text, "python", 4, &format!("{head}|")), format!("{head}:\n    |"));
    }
    check(
        "python",
        4,
        &[
            ("def f(x|", "def f(x):\n    |"),
            ("match = 5|", "match = 5\n|"),
            ("def foo|", "def foo():\n    |"),
            ("def foo(|", "def foo():\n    |"),
            ("class A:\n    def paint|", "class A:\n    def paint(self):\n        |"),
            ("class A:\n    def paint(|", "class A:\n    def paint(self):\n        |"),
            ("class A:\n    def paint()|", "class A:\n    def paint(self):\n        |"),
            ("class A:\n    def paint|  # note", "class A:\n    def paint(self):  # note\n        |"),
            ("class A:\n    def paint(x|", "class A:\n    def paint(x):\n        |"),
            ("class A:\n    def paint(self)|", "class A:\n    def paint(self):\n        |"),
            (
                "class A:\n    @staticmethod\n    def paint(|",
                "class A:\n    @staticmethod\n    def paint():\n        |",
            ),
            (
                "class A:\n    def run(self):\n        def helper|",
                "class A:\n    def run(self):\n        def helper():\n            |",
            ),
        ],
    );
}

#[test]
fn elements_of_collections() {
    check(
        "python",
        4,
        &[
            ("d = {\n    \"key\"|\n}", "d = {\n    \"key\": |\n}"),
            ("d = {\n    key|\n}", "d = {\n    key: |\n}"),
            ("d = {\n    \"key\"|  # note\n}", "d = {\n    \"key\": |  # note\n}"),
            ("s = {\n    a,\n    b|\n}", "s = {\n    a,\n    b,\n    |\n}"),
            ("xs = [\n    1|\n    2,\n]", "xs = [\n    1,\n    |\n    2,\n]"),
            ("xs = [\n    1|\n]", "xs = [\n    1,\n    |\n]"),
            ("t = (\n    1|\n    2,\n)", "t = (\n    1,\n    |\n    2,\n)"),
            ("t = (\n    1|\n)", "t = (\n    1\n    |\n)"),
            ("d = {\n    \"a\": 1|\n}", "d = {\n    \"a\": 1,\n    |\n}"),
            ("xs = [\n    1|  # one\n]", "xs = [\n    1,  # one\n    |\n]"),
        ],
    );
    check(
        "typescript",
        2,
        &[
            ("const o = {\n  key|\n};", "const o = {\n  key,\n  |\n};"),
            ("const o = {\n  \"a b\"|\n};", "const o = {\n  \"a b\": |\n};"),
            ("const xs = [\n  1|\n];", "const xs = [\n  1,\n  |\n];"),
            ("const o = {\n  a: 1|\n};", "const o = {\n  a: 1,\n  |\n};"),
        ],
    );
}

#[test]
fn java_with_the_syntax_tree() {
    let body = |line: &str| format!("class A {{\n    void f() {{\n{line}\n    }}\n}}\n");
    let cases = [
        ("        if (a > 0|\n        b();", "        if (a > 0) {\n            |\n        }\n        b();"),
        (
            "        if (Strings.isBlank(a)| {\n            return;\n        }",
            "        if (Strings.isBlank(a)) {\n            |\n            return;\n        }",
        ),
        ("        int[] x = {1, 2|\n        foo();", "        int[] x = {1, 2};\n        |\n        foo();"),
        ("        for|", "        for (|) {\n        }"),
        ("        String m = \"hello|", "        String m = \"hello\";\n        |"),
        ("        f(\"a\\\"b\", '\"')|", "        f(\"a\\\"b\", '\"');\n        |"),
        ("        int a = 1| // one\n        g();", "        int a = 1; // one\n        |\n        g();"),
        ("        foo(a, b)|", "        foo(a, b);\n        |"),
        ("        return foo(x)|", "        return foo(x);\n        |"),
        ("        throw new Error(m)|", "        throw new Error(m);\n        |"),
        (
            "        var a = list(1)|\n                .map(x);\n        g();",
            "        var a = list(1)\n                .map(x);\n        |\n        g();",
        ),
    ];
    for (before, after) in cases {
        assert_eq!(run(by_tree, "java", 4, &body(before)), body(after), "{before}");
    }
    check_tree(
        "java",
        4,
        &[
            ("public class App|\n", "public class App {\n    |\n}\n"),
            (
                "class A {\n    private static <T> List<T> of(T a, int b) throws IOException|\n}\n",
                "class A {\n    private static <T> List<T> of(T a, int b) throws IOException {\n        |\n    }\n}\n",
            ),
            ("class A {\n    public A()|\n}\n", "class A {\n    public A() {\n        |\n    }\n}\n"),
            ("class A {\n    abstract void run()|\n}\n", "class A {\n    abstract void run();\n    |\n}\n"),
        ],
    );
}

#[test]
fn other_languages_with_the_syntax_tree() {
    check("rust", 4, &[("    let s: &'a str = x|\n", "    let s: &'a str = x;\n    |\n")]);
    check_tree(
        "csharp",
        4,
        &[
            (
                "class A {\n    void F() {\n        Foo(a, bar(2|\n        var b = 2;\n    }\n}\n",
                "class A {\n    void F() {\n        Foo(a, bar(2));\n        |\n        var b = 2;\n    }\n}\n",
            ),
            (
                "class A\n{\n    public void Greet()|\n    {\n    }\n}\n",
                "class A\n{\n    public void Greet()\n    {\n        |\n    }\n}\n",
            ),
        ],
    );
    check_tree(
        "kotlin",
        4,
        &[(
            "fun f() {\n    val b = listOf(1)|\n        .map { it }\n    return b\n}\n",
            "fun f() {\n    val b = listOf(1)\n        .map { it }\n    |\n    return b\n}\n",
        )],
    );
}

#[test]
fn blocks_that_end_in_end() {
    check_tree(
        "ruby",
        2,
        &[
            ("def f(x)|\n  x\nend\n", "def f(x)\n  |\n  x\nend\n"),
            ("def f(x)\n  if x > 0|\n  puts x\nend\n", "def f(x)\n  if x > 0\n    |\n  end\n  puts x\nend\n"),
        ],
    );
    check_tree(
        "lua",
        2,
        &[(
            "function f()\n  if x > 0|\n  print(a)\nend\n",
            "function f()\n  if x > 0 then\n    |\n  end\n  print(a)\nend\n",
        )],
    );
    check_tree(
        "elixir",
        2,
        &[("    if x > 0|\n    IO.puts(a)\n  end\n", "    if x > 0 do\n      |\n    end\n    IO.puts(a)\n  end\n")],
    );
}

#[test]
fn only_what_changed_is_edited_and_several_carets_do_nothing() {
    let out = complete("foo(a\nbar();", &[Sel::caret(2)], "typescript", "  ").unwrap();
    assert_eq!((out.edits, out.sels), (vec![(5..5, ");\n".into())], vec![Sel::caret(8)]));
    assert_eq!(complete("a\nb", &[Sel::caret(0), Sel::caret(2)], "typescript", "  "), None);
    let found = scan("foo(a, \"(\", [1", super::QUOTES);
    assert_eq!(found.open.iter().map(|(_, c)| *c).collect::<String>(), "([");
}
