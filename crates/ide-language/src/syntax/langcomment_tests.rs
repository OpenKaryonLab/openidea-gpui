use super::*;
use std::sync::LazyLock;

static SYNTAX: LazyLock<Syntax> = LazyLock::new(Syntax::new);

fn lang(id: &str) -> LanguageId {
    LanguageId::new(id)
}

/// The strings with a language in `text`, as `grammar:part|part`.
fn fragments(id: &str, text: &str) -> Vec<String> {
    let read = |p: crate::ParsedTree<'_>| comment_injections(p.grammar, p.tree.root_node(), text);
    let found = SYNTAX.with_parsed(&lang(id), text, &|| false, read).unwrap();
    let parts = |ranges: &[Range<usize>]| ranges.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>().join("|");
    found.iter().map(|(grammar, ranges)| format!("{grammar}:{}", parts(ranges))).collect()
}

#[test]
fn a_comment_names_the_language_of_the_string_after_it() {
    for (id, text, expected) in [
        (
            "java",
            "class A {\n  // language=SQL\n  @Dep(\"x\")\n  static String q = \"a \" +\n    \"b \\n\" + \"c\";\n}",
            &["sql:a |b |c"][..],
        ),
        (
            "java",
            "class A {\n  String json() {\n    // language=JSON\n    String b = \"\"\"\n  {}\n  \"\"\";\n    run(/* language=GenericSQL */ \"D\");\n    // language=JPAQL\n    return \"U\";\n  }\n}",
            &["json:\n  {}\n  ", "sql:D", "sql:U"],
        ),
        ("java", "interface R {\n  @Other(/* language=SQL */ \"S\")\n  void o();\n}", &["sql:S"]),
        (
            "typescript",
            "// language=SQL\nconst find = \"S\";\nsend(/* language=JSON */ '{\"a\": 4}');\n// language=HTML\nconst row = `<td>${name}</td>`;",
            &["sql:S", "json:{\"a\": 4}", "html:<td>|</td>"],
        ),
        ("typescriptreact", "// language=SQL\nexport const q = \"S\";", &["sql:S"]),
        (
            "python",
            "# language=sql\nF = \"S\"\n\ndef d():\n    # language=SQL\n    return \"D\"\n\nrun(# language=json\n    '{}')\n",
            &["sql:S", "sql:D", "json:{}"],
        ),
        (
            "python",
            "# language=sql\nQ = \"\"\"\n  S\n\"\"\"\n# language=sql\nR = r\"S \\d\"\n# language=sql\nF = f\"S {col} F\"\n# language=sql\nC = (\n  \"a \"\n  \"b\"\n)\n",
            &["sql:\n  S\n", "sql:S \\d", "sql:S | F", "sql:a |b"],
        ),
        (
            "go",
            "package a\n\n// language=SQL\nconst find = \"S\\t1\"\n\nfunc f() string {\n\t// language=sql\n\treturn `D`\n}\n",
            &["sql:S|1", "sql:D"],
        ),
        (
            "rust",
            "// language=SQL\nconst A: &str = \"a\\n\";\nfn f() {\n    // language=SQL\n    let q = r#\"s\"#;\n    run(/* language=JSON */ \"1\");\n}",
            &["sql:a", "sql:s", "json:1"],
        ),
        (
            "cpp",
            "struct D {\n  // language=SQL\n  const char* f = u8\"S \"\n    \"F\";\n  // language=JSON\n  const char* r = R\"tag({\"c\": 4})tag\";\n};\nconst char* fn() {\n  run(/* language=HTML */ \"<b>\");\n  // language=SQL\n  return \"D\"sv;\n}",
            &["sql:S |F", "json:{\"c\": 4}", "html:<b>", "sql:D"],
        ),
        ("cpp", "// language=SQL\nauto q = \"S \"s + \"F\"s;", &["sql:S |F"]),
        ("cpp", "void f() { run(/* language=SQL */ \"S \"s + \"F\"s); }", &["sql:S |F"]),
        ("cpp", "void f() { run(/* language=SQL */ \"S\" == \"other\"); }", &["sql:S"]),
        ("cpp", "// language=SQL\nbool eq = \"S\" == \"other\";", &["sql:S"]),
        ("c", "// language=SQL\nconst char* q = \"S 1\\nF\";", &["sql:S 1|F"]),
        (
            "php",
            "<?php\nclass D {\n  // language=SQL\n  public const F = \"S\";\n  // language=SQL\n  private string $q = \"S $id F {$u->n}\";\n  function m() {\n    # language=JSON\n    $j = '{\"c\": 4}';\n    /* language=SQL */\n    $m = \"S \" . \"F\";\n    $x ?? /* language=SQL */ throw new E(\"I\");\n  }\n}",
            &["sql:S", "sql:S | F ", "json:{\"c\": 4}", "sql:S |F", "sql:I"],
        ),
        (
            "php",
            "<?php\nfunction f() {\n\t// language=YAML\n\t$y = <<<'YAML'\n\ta: 1\n\tb:\n\t  c: 2\n\tYAML;\n\t// language=HTML\n\t$h = <<<HTML\n\t<s>$a</s>\n\tHTML;\n}",
            &["yaml:a: 1\n|b:\n|  c: 2", "html:<s>|</s>"],
        ),
        ("php", "<?php\nassert(/* language=SQL */ \"S\" === \"other\");", &["sql:S"]),
        ("php", "<?php\n// language=SQL\n$q = \"S\" ?? \"other\";", &["sql:S"]),
        (
            "yaml",
            "# language=SQL\nquery: S * F\n# language=SQL\nquoted: 'S hi'\n# language=JSON\np: |2-\n  {\"c\": 42}\n# language=Python\ns: |\n  def g():\n    return 7\nic: # language=SQL\n  \"S 9\"\n",
            &["sql:S * F", "sql:S hi", "json:{\"c\": 42}", "python:def g():\n|  return 7", "sql:S 9"],
        ),
        (
            "yaml",
            "items:\n  # language=SQL\n  - \"D\"\n  # language=HTML\n  - |\n    <s>ok</s>\n  - # language=JSON\n    '{}'\nq1:\n  # language=SQL\n  &a \"S\"\nq2:\n  # language=SQL\n  !!str |\n    D\n",
            &["sql:D", "html:<s>ok</s>", "json:{}", "sql:S", "sql:D\n"],
        ),
        ("yaml", "# language=SQL\n- S 1\n", &["sql:S 1"]),
    ] {
        assert_eq!(fragments(id, text), expected, "{id}: {text}");
    }
}

#[test]
fn other_strings_have_no_language() {
    for (id, text) in [
        ("java", "class D {\n  void m() {\n    // language=SQL\n    int n = 1;\n    String later = \"S\";\n  }\n}"),
        ("java", "class D {\n  // not a language comment\n  String p = \"S\";\n}"),
        ("java", "class D {\n  // see language=SQL\n  String p = \"S\";\n}"),
        ("php", "<?php\n// language=SQL\n$f = function($a = \"S\") { return \"D\"; };"),
        ("yaml", "# language=SQL\nnested:\n  sub: \"S\"\n"),
        ("yaml", "m:\n  # language=SQL\n  &m\n  inner: \"S\"\n"),
        ("python", "# just a note\nQ = \"S\""),
        ("css", "/* language=SQL */ a { content: \"S\" }"),
    ] {
        assert_eq!(fragments(id, text), [""; 0], "{id}: {text}");
    }
}

#[test]
fn kotlin_strings_are_found_in_expressions() {
    for (text, expected) in [
        ("// language=SQL\nprivate const val Q: String = \"S 1\"", "sql:S 1"),
        ("// language=JSON\nbody.text = \"{}\"", "json:{}"),
        ("fun q(): String {\n  // language=SQL\n  return \"S 1\"\n}", "sql:S 1"),
        ("val a = run(1, /* language=SQL */ \"S 1\", \"x\")", "sql:S 1"),
        ("val a = run(\n  // language=SQL\n  sql = \"S 1\",\n  id = \"x\",\n)", "sql:S 1"),
        ("fun f() {\n  // language=SQL\n  db.query(id, \"S 1\") { it }\n}", "sql:S 1"),
        ("val q = // language=SQL\n  \"S 1\"", "sql:S 1"),
        ("// language=SQL\nval q =\n  \"S 1\"", "sql:S 1"),
        ("// language=SQL\ndb\n  .query(\"S 1\")", "sql:S 1"),
        ("// language=SQL\n@Suppress(\"x\")\nval q = \"S 1\"", "sql:S 1"),
        ("class A {\n  // language=SQL\n  @Suppress(\"x\")\n  val q = \"S 1\"\n}", "sql:S 1"),
        ("// language=SQL\nqueries[\"find\"] = \"S 1\"", "sql:S 1"),
        ("// language=SQL\nval q = if (k == \"a\") \"S 1\" else \"x\"", "sql:S 1"),
        ("val q = /* language=SQL */ if (k == \"a\") \"S 1\" else \"x\"", "sql:S 1"),
        ("val a = run(\n  // language=SQL\n  if (all) \"S 1\" else \"x\"\n)", "sql:S 1"),
        ("// language=JSON\nval m: Map<String, (Int) -> List<A?>> = read(\"{}\")", "json:{}"),
        ("// language=JSON\nval m = read<Map<String, Any>>(\"{}\")", "json:{}"),
        ("//language = SQL\nval q = \"S 1\"", "sql:S 1"),
        ("// language=SQL\r\nval q =\r\n  \"S 1\"", "sql:S 1"),
        ("fun f() {\n  // language=HTML\n  +\"<b>\"\n  +\"plain\"\n}", "html:<b>"),
        ("fun f() {\n  a()\n  // language=HTML\n  +\"<b>\"\n}", "html:<b>"),
        ("// language=SQL\nval q = \"\"\"\n  S 1\n\"\"\".trimIndent()", "sql:\n  S 1\n"),
    ] {
        assert_eq!(fragments("kotlin", text), [expected], "{text}");
    }
    for text in [
        "// language=SQL\nval n = 1\nval later = \"S\"",
        "// language=SQL\nval a: String?\nval later = \"S\"",
        "val a = run(/* language=SQL */ id, \"S\")",
        "// language=SQL\nfun q(): String { return \"S\" }",
        "// language=SQL\nprivate suspend fun q(a: String = \"S\") = a",
        "// language=SQL\nval q by lazy { \"S\" }",
        "fun f() {\n  // language=SQL\n  if (a == \"S\") b()\n}",
        "val a = run({\n  // language=SQL\n  a()\n  b(\"S\")\n})",
        "// the language is SQL\nval q = \"S\"",
        "val a = \"// language=SQL\"\nval q = \"S\"",
        "/* see // language=SQL */ val q = \"S\"",
        "/** language=SQL */\nval q = \"S\"",
        "// language=SQL\nval q = \"\"\nval later = \"S\"",
        "// language=SQL",
    ] {
        assert_eq!(fragments("kotlin", text), [""; 0], "{text}");
    }
}

#[test]
fn kotlin_text_has_no_escapes_and_substitutions() {
    for (value, expected) in [
        (r#""a\"b\n\u0041\$c""#, "a|b|c"),
        (r#""id = $id AND n = ${names["}"] ?: '"'}!""#, "id = | AND n = |!"),
        ("\"a $`my name` b\"", "a | b"),
        ("\"$1 $ $$\"", "$1 $ $$"),
        ("\"\"\"\n  a \\n \"b\" ${c} $\n\"\"\"", "\n  a \\n \"b\" | $\n"),
        (r#"$$"""{"$ref": "$$ref", "n": $${n}, "$$$x"}""""#, r#"{"$ref": "|", "n": |, "$|"}"#),
        ("\"a \" +\n  \"b\" + /* c */ \"d\"", "a |b|d"),
        ("\"a\" + name(1, \"x\").y!! + \"b\"", "a|b"),
        ("prefix + \"a\" + \"b\"", "a|b"),
        ("\"a\"\n+\"b\"", "a"),
        ("(\"a\"\n  + \"b\")", "a|b"),
        ("\"a\".plus(\"b\")", "a"),
        ("\"a\" + names.joinToString { it.name } + \"b\"", "a|b"),
    ] {
        assert_eq!(
            fragments("kotlin", &format!("// language=X\nval q = {value}")),
            [format!("x:{expected}")],
            "{value}"
        );
    }
}

/// `|` marks the caret, `¦` in a text with a `|` of its own.
fn unmarked(marked: &str) -> (String, usize) {
    let mark = if marked.contains('¦') { '¦' } else { '|' };
    (marked.replacen(mark, "", 1), marked.find(mark).unwrap())
}

fn show(text: &str, change: &Change) -> String {
    let mut out = change.applied(text);
    out.insert(change.caret, '¦');
    out
}

#[test]
fn a_language_is_injected_and_taken_away() {
    for (id, before, after) in [
        (
            "java",
            "class A {\n  @Deprecated\n  static final String Q = \"sel|ect 1\";\n}",
            "class A {\n  // language=SQL\n  @Deprecated\n  static final String Q = \"sel|ect 1\";\n}",
        ),
        (
            "java",
            "class A {\n  String q =\n      \"sel|ect 1\";\n}",
            "class A {\n  String q =\n      // language=SQL\n      \"sel|ect 1\";\n}",
        ),
        (
            "java",
            "class A {\n  String q = \"select 1 \" +\n      \"fr|om a\";\n}",
            "class A {\n  // language=SQL\n  String q = \"select 1 \" +\n      \"fr|om a\";\n}",
        ),
        (
            "java",
            "class A {\n\tString q() {\n\t\treturn \"\"\"\n\t\t\tsel|ect 1\n\t\t\t\"\"\";\n\t}\n}",
            "class A {\n\tString q() {\n\t\t// language=SQL\n\t\treturn \"\"\"\n\t\t\tsel|ect 1\n\t\t\t\"\"\";\n\t}\n}",
        ),
        (
            "java",
            "class A {{\n  run(\"a\", \"sel|ect 1\");\n}}",
            "class A {{\n  run(\"a\", /* language=SQL */ \"sel|ect 1\");\n}}",
        ),
        (
            "java",
            "class A {{ run(\"a\", \"sel|ect\" + \" 1\"); }}",
            "class A {{ run(\"a\", /* language=SQL */ \"sel|ect\" + \" 1\"); }}",
        ),
        ("java", "class A {\n  String q = \"|\";\n}", "class A {\n  // language=SQL\n  String q = \"|\";\n}"),
        ("javascript", "const q = tx`sel|ect 1`;", "// language=SQL\nconst q = tx`sel|ect 1`;"),
        ("javascript", "const q = 'sel|ect 1';", "// language=SQL\nconst q = 'sel|ect 1';"),
        (
            "javascript",
            "  db.run(`\n    sel|ect ${id}\n  `);",
            "  // language=SQL\n  db.run(`\n    sel|ect ${id}\n  `);",
        ),
        (
            "typescript",
            "const q = {\n  a: \"sel|ect 1\",\n};",
            "const q = {\n  a: /* language=SQL */ \"sel|ect 1\",\n};",
        ),
        ("typescript", "const q = `a ${f('sel|ect 1')}`;", "const q = `a ${f(/* language=SQL */ 'sel|ect 1')}`;"),
        ("typescriptreact", "export const q = \"sel|ect 1\";", "// language=SQL\nexport const q = \"sel|ect 1\";"),
        (
            "python",
            "def f():\n    q = \"\"\"\n    sel|ect 1\n    \"\"\"\n",
            "def f():\n    # language=SQL\n    q = \"\"\"\n    sel|ect 1\n    \"\"\"\n",
        ),
        (
            "python",
            "def f():\n    q = \\\n        \"sel|ect 1\"\n",
            "def f():\n    # language=SQL\n    q = \\\n        \"sel|ect 1\"\n",
        ),
        ("python", "q = \"a \\|n b\"\n", "# language=SQL\nq = \"a \\|n b\"\n"),
        (
            "python",
            "run(\n    1,\n    \"sel|ect 1\",\n)\n",
            "run(\n    1,\n    # language=SQL\n    \"sel|ect 1\",\n)\n",
        ),
        ("go", "package a\n\nvar q = `sel|ect 1`\n", "package a\n\n// language=SQL\nvar q = `sel|ect 1`\n"),
        (
            "go",
            "package a\n\nfunc f() {\n\tdb.Query(ctx, \"x\", \"sel|ect 1\")\n}\n",
            "package a\n\nfunc f() {\n\tdb.Query(ctx, \"x\", /* language=SQL */ \"sel|ect 1\")\n}\n",
        ),
        (
            "rust",
            "fn f() {\n    let q = r#\"sel|ect 1\"#;\n}\n",
            "fn f() {\n    // language=SQL\n    let q = r#\"sel|ect 1\"#;\n}\n",
        ),
        ("c", "const char *q = \"sel|ect 1\";\n", "// language=SQL\nconst char *q = \"sel|ect 1\";\n"),
        (
            "cpp",
            "void f() {\n  run(\"a\", R\"(sel|ect 1)\");\n}\n",
            "void f() {\n  run(\"a\", /* language=SQL */ R\"(sel|ect 1)\");\n}\n",
        ),
        ("php", "<?php\n$q = 'sel|ect 1';\n", "<?php\n// language=SQL\n$q = 'sel|ect 1';\n"),
        ("kotlin", "val q = \"sel|ect 1\"", "// language=SQL\nval q = \"sel|ect 1\""),
        ("kotlin", "@A\nval q = \"sel|ect 1\"", "// language=SQL\n@A\nval q = \"sel|ect 1\""),
        ("yaml", "a: 1\nq: |\n  sel¦ect 1\n", "a: 1\n# language=SQL\nq: |\n  sel¦ect 1\n"),
        ("yaml", "q: 'sel|ect 1'\n", "# language=SQL\nq: 'sel|ect 1'\n"),
        ("yaml", "a:\n  b: 1\n  q: 'sel|ect 1'\n", "a:\n  b: 1\n  # language=SQL\n  q: 'sel|ect 1'\n"),
        ("yaml", "a:\n  - x\n  - 'sel|ect 1'\n", "a:\n  - x\n  # language=SQL\n  - 'sel|ect 1'\n"),
        ("yaml", "- 'sel|ect 1'\n", "# language=SQL\n- 'sel|ect 1'\n"),
        ("yaml", "a: 1\nq: sel|ect 1\n", "a: 1\n# language=SQL\nq: sel|ect 1\n"),
        ("yaml", "a:\n  q: 'sel|ect 1'\n", "a:\n  # language=SQL\n  q: 'sel|ect 1'\n"),
    ] {
        let (text, caret) = unmarked(before);
        let (expected, at) = unmarked(after);
        let change = SYNTAX.inject_language(&lang(id), &text, caret, "SQL");
        let change = change.unwrap_or_else(|| panic!("{id}: {before}\n{:?}", SYNTAX.debug_tree(&lang(id), &text)));
        assert_eq!(show(&text, &change), show(&expected, &Change { edits: Vec::new(), caret: at }), "{id}: {before}");
        assert_eq!(SYNTAX.uninject_language(&lang(id), &text, caret), None, "{id}: {before}");
        // The string is found from the comment, and the comment goes away again.
        assert_eq!(SYNTAX.inject_language(&lang(id), &expected, at, "JSON"), None, "{id}: {after}");
        if !text.contains("q = \"\";") {
            assert_eq!(fragments(id, &expected).len(), 1, "{id}: {after}");
        }
        let back = SYNTAX.uninject_language(&lang(id), &expected, at).unwrap_or_else(|| panic!("{id}: {after}"));
        assert_eq!((back.applied(&expected), back.caret), (text, caret), "{id}: {after}");
    }
}

#[test]
fn a_language_is_not_injected_where_no_comment_fits() {
    for (id, marked) in [
        ("java", "class A { String q| = \"x\"; }"),
        ("java", "class A { String q = |\"x\"; }"),
        ("java", "interface A {\n  @org.apache.ibatis.annotations.Select(\"sel|ect 1\")\n  void f();\n}"),
        ("java", "interface A {\n  @Select(\"|\")\n  void f();\n}"),
        ("javascript", "import a from \"./|a\";"),
        ("javascript", "export * from \"./|a\";"),
        ("javascript", "const q = sql`sel|ect 1`;"),
        ("javascript", "const q = sql`${a}|`;"),
        ("typescript", "declare module \"|a\" {}"),
        ("javascript", "const q = `a ${b|c} d`;"),
        ("javascript", "const q = `a ${b.map((i) => i.i|d)} d`;"),
        ("python", "q = f\"a {b|c} d\"\n"),
        ("php", "<?php\n$q = \"a $b|c d\";\n"),
        ("php", "<?php\n$q = \"a {$b|c} d\";\n"),
        ("go", "package a\n\nimport \"f|mt\"\n"),
        ("go", "package a\n\ntype A struct {\n\tB int `json:\"|b\"`\n}\n"),
        ("c", "#include \"a|.h\"\n"),
        ("cpp", "extern \"|C\" {}\n"),
        ("python", "run(a, \"x\", \"sel|ect 1\")\n"),
        ("yaml", "ke|y: 1\n"),
        ("yaml", "- q: 'sel|ect 1'\n"),
        ("css", "a { content: \"|x\" }"),
    ] {
        let (text, caret) = unmarked(marked);
        assert_eq!(SYNTAX.inject_language(&lang(id), &text, caret, "SQL"), None, "{id}: {marked}");
        assert_eq!(SYNTAX.uninject_language(&lang(id), &text, caret), None, "{id}: {marked}");
    }
}

#[test]
fn only_the_strings_own_comment_is_removed() {
    for (before, after) in [
        (
            "class A {\n  int a; // language=SQL\n  String q = \"|x\";\n}",
            "class A {\n  int a;\n  String q = \"¦x\";\n}",
        ),
        ("class A {\n  /* language=SQL */ String q = \"|x\";\n}", "class A {\n  String q = \"¦x\";\n}"),
        ("class A {\n  // language=Nope\n  String q = \"|x\";\n}", "class A {\n  String q = \"¦x\";\n}"),
    ] {
        let (text, caret) = unmarked(before);
        let change = SYNTAX.uninject_language(&lang("java"), &text, caret).unwrap();
        assert_eq!(show(&text, &change), after);
    }
    let (text, caret) = unmarked("class A {{\n  // language=SQL\n  run(\"select 1\", \"|x\");\n}}");
    assert_eq!(SYNTAX.uninject_language(&lang("java"), &text, caret), None);
    let change = SYNTAX.inject_language(&lang("java"), &text, caret, "JSON").unwrap();
    let expected = "class A {{\n  // language=SQL\n  run(\"select 1\", /* language=JSON */ \"¦x\");\n}}";
    assert_eq!(show(&text, &change), expected);
}

#[test]
fn the_id_is_completed_in_the_comment_only() {
    let start = |id: &str, marked: &str| {
        let (text, caret) = unmarked(marked);
        SYNTAX.language_id_at(&lang(id), &text, caret).map(|at| caret - at)
    };
    for (id, marked, typed) in [
        ("java", "class A {\n  // language=S|\n  String q = \"\";\n}", 1),
        ("kotlin", "/* language=| */", 0),
        ("python", "# language = |\nq = \"\"", 0),
        ("cpp", "// language=|\nconst char* q = \"\";", 0),
        ("php", "<?php\n# language=js|\n$q = \"\";", 2),
        ("yaml", "# language=|\nq: x\n", 0),
    ] {
        assert_eq!(start(id, marked), Some(typed), "{id}: {marked}");
    }
    for (id, marked) in [
        ("kotlin", "val language=|1"),
        ("kotlin", "val a = \"// language=|\""),
        ("java", "// language=SQL |"),
        ("java", "// language|=SQL"),
        ("css", "/* language=| */"),
    ] {
        assert_eq!(start(id, marked), None, "{id}: {marked}");
    }
}
