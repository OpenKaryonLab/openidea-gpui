//! The cases of the web version's `semantic/python/*.test.ts` for [`super::python_rewrites`]. `¦` is the caret.

use crate::{Intention, IntentionStyle, LanguageId, Syntax};

/// What the caret position in a case gives.
enum Is {
    /// The intention starting with this title rewrites the text to this one (with `¦`, the caret is checked too).
    Text(&'static str, &'static str),
    /// Exactly these intentions among the ones starting with the first text are offered.
    Titles(&'static str, &'static [&'static str]),
    Offered(&'static str),
    Absent(&'static str),
}
use Is::{Absent, Offered, Text, Titles};

fn at_caret(marked: &str) -> (String, Vec<Intention>) {
    let at = marked.find('¦').expect("a caret");
    let text = marked.replacen('¦', "", 1);
    let found = Syntax::new().python_intentions(&LanguageId::new("python"), &text, at, &[], "rest", "    ");
    let mut found: Vec<Intention> = found.into_iter().map(Into::into).collect();
    let style = IntentionStyle { unit: "    ".into(), php_level: None };
    found.extend(Syntax::new().intentions(&LanguageId::new("python"), &text, at..at, &style));
    (text, found)
}

fn apply(text: &str, intention: &Intention) -> String {
    let mut out = text.to_owned();
    for (range, insert) in intention.edits.iter().rev() {
        out.replace_range(range.clone(), insert);
    }
    out
}

fn check(cases: &[(&str, Is)]) {
    let mut wrong = Vec::new();
    for (marked, is) in cases {
        let (text, found) = at_caret(marked);
        let titled = |title: &str| found.iter().find(|i| i.title.starts_with(title));
        let (expected, actual) = match is {
            Text(title, expected) => {
                let done = titled(title).map(|i| {
                    let mut done = apply(&text, i);
                    if expected.contains('¦') {
                        done.insert(i.select.start, '¦');
                    }
                    done
                });
                (format!("{:?}", Some(expected)), format!("{done:?}"))
            }
            Titles(prefix, expected) => {
                let titles: Vec<&str> =
                    found.iter().map(|i| i.title.as_ref()).filter(|t| t.starts_with(prefix)).collect();
                // "Convert " asks for the kinds of literals.
                let titles: Vec<&str> = titles
                    .into_iter()
                    .filter(|t| *prefix != "Convert " || !(t.contains("dict") || t.contains("lambda")))
                    .collect();
                (format!("{expected:?}"), format!("{titles:?}"))
            }
            Offered(title) => ("offered".into(), if titled(title).is_some() { "offered" } else { "absent" }.into()),
            Absent(title) => ("absent".into(), if titled(title).is_some() { "offered" } else { "absent" }.into()),
        };
        if expected != actual {
            wrong.push(format!("{marked:?}\n  expected {expected}\n  actual   {actual}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {} cases:\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}

#[test]
fn a_literal_converts_between_list_tuple_and_set() {
    check(&[
        ("x = [1¦, 2]\n", Titles("Convert ", &["Convert list to tuple", "Convert list to set"])),
        ("x = (1¦, 2)\n", Titles("Convert ", &["Convert tuple to list", "Convert tuple to set"])),
        ("x = {1¦, 2}\n", Titles("Convert ", &["Convert set to list", "Convert set to tuple"])),
        ("x = [1¦, 2]\n", Text("Convert list to tuple", "x = (1, 2)\n")),
        ("x = [1¦, 2]\n", Text("Convert list to set", "x = {1, 2}\n")),
        ("x = (1¦, 2)\n", Text("Convert tuple to list", "x = [1, 2]\n")),
        ("x = {*a, 2¦,}\n", Text("Convert set to tuple", "x = (*a, 2,)\n")),
        (
            "x = [\n    1,  # (one)\n    ¦2,  # two]\n]\n",
            Text("Convert list to tuple", "x = (\n    1,  # (one)\n    2,  # two]\n)\n"),
        ),
        ("x = [¦1]\n", Text("Convert list to tuple", "x = (1,)\n")),
        ("x = [¦1,]\n", Text("Convert list to tuple", "x = (1,)\n")),
        ("x = {¦*a}\n", Text("Convert set to tuple", "x = (*a,)\n")),
        ("x = [\n    ¦1  # one, only\n]\n", Text("Convert list to tuple", "x = (\n    1,  # one, only\n)\n")),
        ("x = (¦1,)\n", Text("Convert tuple to list", "x = [1]\n")),
        ("x = (¦1 , )\n", Text("Convert tuple to set", "x = {1}\n")),
        ("x = (\n    ¦1,\n)\n", Text("Convert tuple to list", "x = [\n    1,\n]\n")),
        ("x = (¦1,  # one\n)\n", Text("Convert tuple to list", "x = [1,  # one\n]\n")),
        ("x = [¦f(1, 2)]\n", Text("Convert list to tuple", "x = (f(1, 2),)\n")),
        ("x = [¦]\n", Titles("Convert ", &["Convert list to tuple"])),
        ("x = [¦]\n", Text("Convert list to tuple", "x = ()\n")),
        ("x = (¦)\n", Titles("Convert ", &["Convert tuple to list"])),
        ("x = [(1, ¦2), 3]\n", Text("Convert tuple to list", "x = [[1, 2], 3]\n")),
        ("x = [(1, 2), ¦3]\n", Text("Convert list to tuple", "x = ((1, 2), 3)\n")),
        ("x = ¦[1, 2]\n", Text("Convert list to tuple", "x = (1, 2)\n")),
        ("x = [1, 2]¦\n", Text("Convert list to tuple", "x = (1, 2)\n")),
        ("f([1, 'a¦b'])\n", Text("Convert list to tuple", "f((1, 'ab'))\n")),
        ("x = [[1], 2¦]\n", Titles("Convert ", &["Convert list to tuple"])),
        ("x = ({'a': 1}, 2¦)\n", Titles("Convert ", &["Convert tuple to list"])),
        ("x = ([i for i in y], 2¦)\n", Titles("Convert ", &["Convert tuple to list"])),
        ("x = [(1, [2]), 3¦]\n", Titles("Convert ", &["Convert list to tuple"])),
        ("x = [([1]), 3¦]\n", Titles("Convert ", &["Convert list to tuple"])),
        ("x = {(1, 2¦): 3}\n", Titles("Convert ", &[])),
        ("x = {((1, 2¦), 3): 4}\n", Titles("Convert ", &[])),
        ("x = {(1, 2¦), (3, 4)}\n", Titles("Convert ", &[])),
        ("x = {[1, 2¦]: 3}\n", Titles("Convert ", &["Convert list to tuple"])),
        ("x = {1: (2, 3¦)}\n", Titles("Convert ", &["Convert tuple to list", "Convert tuple to set"])),
        ("x = {*(1, 2¦), 3}\n", Titles("Convert ", &["Convert tuple to list", "Convert tuple to set"])),
        ("f'{[1¦, 2]}'\n", Titles("Convert ", &["Convert list to tuple"])),
        ("f'{x in [1¦, 2]}'\n", Text("Convert list to set", "f'{x in {1, 2}}'\n")),
        ("(a¦, b) = c\n", Titles("Convert ", &[])),
        ("[a, (b¦, c)] = d\n", Titles("Convert ", &[])),
        ("((a¦, b)) = c\n", Titles("Convert ", &[])),
        ("x = (a¦, b) = c\n", Titles("Convert ", &[])),
        ("(a¦, b) += c\n", Titles("Convert ", &[])),
        ("(a¦, b), c = d\n", Titles("Convert ", &[])),
        ("for (a¦, b) in c: pass\n", Titles("Convert ", &[])),
        ("for x, (a¦, b) in c: pass\n", Titles("Convert ", &[])),
        ("x = [a for (a¦, b) in c]\n", Titles("Convert ", &[])),
        ("with x as (a¦, b): pass\n", Titles("Convert ", &[])),
        ("with x as y, z as (a¦, b): pass\n", Titles("Convert ", &[])),
        ("with x as (a¦, b), y as z: pass\n", Titles("Convert ", &[])),
        ("with x as [a, (b¦, c)], y as z: pass\n", Titles("Convert ", &[])),
        ("del (a¦, b)\n", Titles("Convert ", &[])),
        ("for x in (a¦, b): pass\n", Titles("Convert ", &["Convert tuple to list", "Convert tuple to set"])),
        ("x = [a for a in (1¦, 2)]\n", Titles("Convert ", &["Convert tuple to list", "Convert tuple to set"])),
        (
            "x = [a for a in b if a in (1¦, 2)]\n",
            Titles("Convert ", &["Convert tuple to list", "Convert tuple to set"]),
        ),
        ("d[(1¦, 2)] = 3\n", Titles("Convert ", &["Convert tuple to list", "Convert tuple to set"])),
        ("def f(a=(1¦, 2)): pass\n", Titles("Convert ", &["Convert tuple to list", "Convert tuple to set"])),
        (
            "def f(a=(1¦, 2), b: int = 3): pass\n",
            Titles("Convert ", &["Convert tuple to list", "Convert tuple to set"]),
        ),
        ("f(a=(1¦, 2), b=3)\n", Titles("Convert ", &["Convert tuple to list", "Convert tuple to set"])),
        ("f = lambda a=(1¦, 2), b=3: a\n", Titles("Convert ", &["Convert tuple to list", "Convert tuple to set"])),
        ("x: list = (1¦, 2)\n", Titles("Convert ", &["Convert tuple to list", "Convert tuple to set"])),
        ("frame[(1¦, 2)]\n", Titles("Convert ", &["Convert tuple to list", "Convert tuple to set"])),
        ("with f((1¦, 2)) as g: pass\n", Titles("Convert ", &["Convert tuple to list", "Convert tuple to set"])),
        ("x = y, (1¦, 2)\n", Titles("Convert ", &["Convert tuple to list", "Convert tuple to set"])),
        ("x: Callable[[int¦], str] = f\n", Titles("Convert ", &[])),
        ("def f() -> Callable[[int¦], str]: pass\n", Titles("Convert ", &[])),
        ("try: pass\nexcept (A¦, B): pass\n", Titles("Convert ", &[])),
        ("try: pass\nexcept ((A¦, B), C): pass\n", Titles("Convert ", &[])),
        ("with (open(a)¦, open(b)): pass\n", Titles("Convert ", &[])),
        ("Handler = Callable[[int¦], str]\n", Titles("Convert ", &[])),
        ("Handler = typing.Callable[[int¦], str]\n", Titles("Convert ", &[])),
        ("type X = dict[str, [int¦]]\n", Titles("Convert ", &[])),
        ("match x:\n    case [1¦, 2]: pass\n", Titles("Convert ", &[])),
        ("x = [i¦ for i in y]\n", Titles("Convert ", &[])),
        ("x = [{'a': 1¦}]\n", Titles("Convert ", &[])),
        ("x = (1¦)\n", Titles("Convert ", &[])),
        ("f(1¦, 2)\n", Titles("Convert ", &[])),
        ("a[1¦]\n", Titles("Convert ", &[])),
        ("x = (1¦, 2\n", Titles("Convert ", &[])),
        ("x = [1¦ 2]\n", Titles("Convert ", &[])),
        ("# [1¦, 2]\n", Titles("Convert ", &[])),
    ]);
}

#[test]
fn de_morgans_laws() {
    check(&[
        ("if a ¦and b: pass", Text("Replace '", "if not (not a or not b): pass")),
        ("if a or¦ b: pass", Text("Replace '", "if not (not a and not b): pass")),
        ("if a and b ¦and c: pass", Text("Replace '", "if not (not a or not b or not c): pass")),
        ("if a ¦and b or c: pass", Text("Replace '", "if not (not a or not b) or c: pass")),
        ("if a and b ¦or c: pass", Text("Replace '", "if not ((not a or not b) and not c): pass")),
        ("if a ¦and (b or c): pass", Text("Replace '", "if not (not a or (not b and not c)): pass")),
        ("if not a ¦and b: pass", Text("Replace '", "if not (a or not b): pass")),
        ("if a and not b ¦or c: pass", Text("Replace '", "if not ((not a or b) and not c): pass")),
        ("if a ¦or not b and c: pass", Text("Replace '", "if not (not a and (b or not c)): pass")),
        ("if not (a ¦and b): pass", Text("Replace '", "if not a or not b: pass")),
        ("if ¦not (a and b): pass", Text("Replace '", "if not a or not b: pass")),
        ("if not¦ (not a or b == 1): pass", Text("Replace '", "if a and b != 1: pass")),
        ("if not ( a ¦or b ): pass", Text("Replace '", "if not a and not b: pass")),
        ("if not (a ¦and b) and c: pass", Text("Replace '", "if (not a or not b) and c: pass")),
        ("if c and not (a ¦or b): pass", Text("Replace '", "if c and not a and not b: pass")),
        ("if c or not (a ¦and b): pass", Text("Replace '", "if c or not a or not b: pass")),
        ("if not not (a ¦and b): pass", Text("Replace '", "if not (not a or not b): pass")),
        ("if x ¦and a == 1: pass", Text("Replace '", "if not (not x or a != 1): pass")),
        ("if x ¦and a != 1: pass", Text("Replace '", "if not (not x or a == 1): pass")),
        ("if x ¦and a is None: pass", Text("Replace '", "if not (not x or a is not None): pass")),
        ("if x ¦and a is  not None: pass", Text("Replace '", "if not (not x or a is None): pass")),
        ("if x ¦and a in b: pass", Text("Replace '", "if not (not x or a not in b): pass")),
        ("if x ¦and a not in b: pass", Text("Replace '", "if not (not x or a in b): pass")),
        ("if x ¦and (a == 1): pass", Text("Replace '", "if not (not x or (a != 1)): pass")),
        ("if x ¦and a < 1: pass", Text("Replace '", "if not (not x or not a < 1): pass")),
        ("if x ¦and a == b == c: pass", Text("Replace '", "if not (not x or not a == b == c): pass")),
        ("if x ¦and a < b in c: pass", Text("Replace '", "if not (not x or not a < b in c): pass")),
        ("if x ¦and a + 1: pass", Text("Replace '", "if not (not x or not a + 1): pass")),
        ("if x ¦and f(a, b and c): pass", Text("Replace '", "if not (not x or not f(a, b and c)): pass")),
        ("if x ¦and (b if c else d): pass", Text("Replace '", "if not (not x or not (b if c else d)): pass")),
        ("if x ¦and (y := f()): pass", Text("Replace '", "if not (not x or not (y := f())): pass")),
        ("if x: pass\nelif a ¦and b: pass", Text("Replace '", "if x: pass\nelif not (not a or not b): pass")),
        ("while a ¦and b: pass", Text("Replace '", "while not (not a or not b): pass")),
        ("assert a ¦and b, m", Text("Replace '", "assert not (not a or not b), m")),
        ("x = c if a ¦and b else d", Text("Replace '", "x = c if not (not a or not b) else d")),
        ("x = [i for i in y if i ¦and b]", Text("Replace '", "x = [i for i in y if not (not i or not b)]")),
        ("match x:\n  case 1 if a ¦and b: pass", Text("Replace '", "match x:\n  case 1 if not (not a or not b): pass")),
        ("x = a > 1 ¦and b is None", Text("Replace '", "x = not (not a > 1 or b is not None)")),
        ("x = not (a ¦and b == 2)", Text("Replace '", "x = not a or b != 2")),
        ("x = not (a ¦and b)", Text("Replace '", "x = not a or not b")),
        ("x = not (not (a in b) ¦and c)", Text("Replace '", "x = (a in b) or not c")),
        ("f(k=not a ¦or True)", Text("Replace '", "f(k=not (a and not True))")),
        ("x = a ¦and b", Absent("Replace '")),
        ("x = a > 1 ¦and b", Absent("Replace '")),
        ("x = a is None ¦and b == 2", Absent("Replace '")),
        ("x = a is None ¦and (c or b == 2)", Absent("Replace '")),
        ("x = a ¦or {}", Absent("Replace '")),
        ("x = not (not a ¦and b)", Absent("Replace '")),
        ("x = a ¦and b if c else d", Absent("Replace '")),
        ("assert c, a ¦or b", Absent("Replace '")),
        ("x = [i ¦and b for i in y]", Absent("Replace '")),
        ("if f(a ¦and b): pass", Absent("Replace '")),
        ("if (a ¦and b) == c: pass", Absent("Replace '")),
        (
            "if (\n    a  # first\n    ¦and b\n): pass",
            Text("Replace '", "if (\n    not (not a  # first\n    or not b)\n): pass"),
        ),
        ("x = not (\n    a ¦and\n    b\n)", Text("Replace '", "x = (\n    not a or\n    not b\n)")),
        ("if a ¦and \\\n    b: pass", Text("Replace '", "if not (not a or \\\n    not b): pass")),
        ("if (not (a ¦and b # why\n)): pass", Text("Replace '", "if ((not a or not b # why\n)): pass")),
        ("if(a)¦and(b): pass", Text("Replace '", "if not (not (a)or not (b)): pass")),
        ("if(a[0])¦and[b]: pass", Text("Replace '", "if not (not (a[0])or not [b]): pass")),
        ("x = not(a ¦and b)if c else d", Text("Replace '", "x = not a or not b if c else d")),
        ("if a==1 ¦and b in(c): pass", Text("Replace '", "if not (a!=1 or b not in(c)): pass")),
        ("x = f\"{not ({1} == a ¦and b)}\"", Text("Replace '", "x = f\"{({1} != a or not b)}\"")),
        ("x = f\"{not (a ¦and b)}\"", Text("Replace '", "x = f\"{not a or not b}\"")),
        ("if ¦a and b: pass", Absent("Replace '")),
        ("if a and b¦: pass", Absent("Replace '")),
        ("if a ¦and¦ b: pass", Absent("Replace '")),
        ("if ¦not a and b: pass", Absent("Replace '")),
        ("if a ¦is not b: pass", Absent("Replace '")),
        ("if ¦not (a): pass", Absent("Replace '")),
        ("x = c ¦if a and b else d", Absent("Replace '")),
        ("if a ¦and : pass", Absent("Replace '")),
        ("if ¦not (): pass", Absent("Replace '")),
        ("x = ¦not (", Absent("Replace '")),
        ("x = a == 1 ¦and lambda: b", Absent("Replace '")),
    ]);
}

#[test]
fn a_conditional_expression_becomes_if_else() {
    check(&[
        (
            "a = self.b[0] = 1 ¦if c else 2",
            Text("Transform conditional", "¦if c:\n    a = self.b[0] = 1\nelse:\n    a = self.b[0] = 2"),
        ),
        ("a, b = p ¦if c else q", Text("Transform conditional", "¦if c:\n    a, b = p\nelse:\n    a, b = q")),
        (
            "class A:\n    x: int = 1 ¦if c else 2\n",
            Text(
                "Transform conditional",
                "class A:\n    x: int\n    ¦if c:\n        x = 1\n    else:\n        x = 2\n",
            ),
        ),
        (
            "self.x: int = 1 ¦if c else 2",
            Text("Transform conditional", "self.x: int\n¦if c:\n    self.x = 1\nelse:\n    self.x = 2"),
        ),
        (
            "x \\\n  : int = 1 ¦if c else 2",
            Text("Transform conditional", "x \\\n  : int\n¦if c:\n    x = 1\nelse:\n    x = 2"),
        ),
        ("rows[next(i)]: int = 1 ¦if c else 2", Absent("Transform conditional")),
        ("f().x: int = 1 ¦if c else 2", Absent("Transform conditional")),
        ("x: Final[int] = 1 ¦if c else 2", Absent("Transform conditional")),
        ("X: TypeAlias = int ¦if c else str", Absent("Transform conditional")),
        (
            "x = 1 if a else 2 ¦if b else 3",
            Text("Transform conditional", "¦if a:\n    x = 1\nelse:\n    x = 2 if b else 3"),
        ),
        (
            "x = (1 ¦if a else 2) if b else 3",
            Text("Transform conditional", "¦if b:\n    x = (1 if a else 2)\nelse:\n    x = 3"),
        ),
        (
            "return_ = (\n    f(\n        1,\n    )\n    ¦if c\n    else g[\n        0\n    ]\n)\n",
            Text(
                "Transform conditional",
                "¦if c:\n    return_ = f(\n        1,\n    )\nelse:\n    return_ = g[\n        0\n    ]\n",
            ),
        ),
        (
            "x = (\n    a +\n    b\n    ¦if c\n    and d\n    else 'p'\n    'q'\n)",
            Text("Transform conditional", "¦if (c\n    and d):\n    x = (a +\n    b)\nelse:\n    x = ('p'\n    'q')"),
        ),
        (
            "x = (\"\"\"a\nb\"\"\" ¦if (n := f()) else n)",
            Text("Transform conditional", "¦if (n := f()):\n    x = \"\"\"a\nb\"\"\"\nelse:\n    x = n"),
        ),
        (
            "def f():\n    return(1 ¦if c else 2)",
            Text("Transform conditional", "def f():\n    ¦if c:\n        return 1\n    else:\n        return 2"),
        ),
        (
            "x = \\\n    a ¦if c \\\n    else b\n",
            Text("Transform conditional", "¦if c:\n    x = a\nelse:\n    x = b\n"),
        ),
        (
            "x = a ¦if c else b  # why\ny = 1",
            Text("Transform conditional", "¦if c:  # why\n    x = a\nelse:\n    x = b\ny = 1"),
        ),
        (
            "x = f(  # one\n    1) ¦if c else b",
            Text("Transform conditional", "¦if c:\n    x = f(  # one\n    1)\nelse:\n    x = b"),
        ),
        ("x = (\n    a  # one\n    ¦if c\n    else b  # two\n)", Absent("Transform conditional")),
        ("x = f(a ¦if c else b)", Absent("Transform conditional")),
        ("x = a ¦if c else b, d", Absent("Transform conditional")),
        ("x = 1 + (a ¦if c else b)", Absent("Transform conditional")),
        ("x = [a ¦if c else b]", Absent("Transform conditional")),
        ("x = lambda: a ¦if c else b", Absent("Transform conditional")),
        ("x = [i ¦for i in y if i]", Absent("Transform conditional")),
        ("f(a ¦if c else b)", Absent("Transform conditional")),
        ("x += a ¦if c else b", Absent("Transform conditional")),
        ("async def f():\n    x = await (a ¦if c else b)", Absent("Transform conditional")),
        ("if z: x = a ¦if c else b", Absent("Transform conditional")),
        ("y = 1; x = a ¦if c else b", Absent("Transform conditional")),
        ("x = a ¦if c else b; y = 1", Absent("Transform conditional")),
        ("if z: \\\n    x = a ¦if c else b", Absent("Transform conditional")),
        ("y = 1; \\\nx = a ¦if c else b", Absent("Transform conditional")),
        ("x = a ¦if c else", Absent("Transform conditional")),
        ("x = a ¦if c", Absent("Transform conditional")),
        ("# C:\\\nx = a ¦if c else b", Text("Transform conditional", "# C:\\\n¦if c:\n    x = a\nelse:\n    x = b")),
        ("¦x = a if c else b", Absent("Transform conditional")),
    ]);
}

#[test]
fn ifs_split_and_join() {
    check(&[
        (
            "if a an¦d b:\n    x()\n    y()\nz()\n",
            Text("Split into 2 'if' statements", "if a:\n    if b:\n        x()\n        y()\nz()\n"),
        ),
        (
            "if a ¦or b:\n    x()\nz()\n",
            Text("Split into 2 'if' statements", "if a:\n    x()\nelif b:\n    x()\nz()\n"),
        ),
        (
            "if a or¦ b:\n    x()\nelif c:\n    y()\nelse:\n    z()\n",
            Text(
                "Split into 2 'if' statements",
                "if a:\n    x()\nelif b:\n    x()\nelif c:\n    y()\nelse:\n    z()\n",
            ),
        ),
        (
            "if a and b ¦and c:\n    x()\n",
            Text("Split into 2 'if' statements", "if a and b:\n    if c:\n        x()\n"),
        ),
        (
            "if a ¦and b and c:\n    x()\n",
            Text("Split into 2 'if' statements", "if a:\n    if b and c:\n        x()\n"),
        ),
        (
            "if a and b ¦or c and d:\n    x()\n",
            Text("Split into 2 'if' statements", "if a and b:\n    x()\nelif c and d:\n    x()\n"),
        ),
        ("if not a ¦and b:\n    x()\n", Text("Split into 2 'if' statements", "if not a:\n    if b:\n        x()\n")),
        (
            "if a ¦and not b and c:\n    x()\n",
            Text("Split into 2 'if' statements", "if a:\n    if not b and c:\n        x()\n"),
        ),
        (
            "async def f():\n    if await a() ¦and b:\n        x()\n",
            Text("Split into 2 'if' statements", "async def f():\n    if await a():\n        if b:\n            x()\n"),
        ),
        ("if not a ¦and b or c:\n    x()\n", Titles("S", &[])),
        (
            "if a:\n    x()\nelif b ¦and c:\n    y()\n",
            Text("Split into 2 'if' statements", "if a:\n    x()\nelif b:\n    if c:\n        y()\n"),
        ),
        (
            "if a:\n    x()\nelif b ¦or c:\n    y()\nelse:\n    z()\n",
            Text(
                "Split into 2 'if' statements",
                "if a:\n    x()\nelif b:\n    y()\nelif c:\n    y()\nelse:\n    z()\n",
            ),
        ),
        ("if (a a¦nd\n        b):\n    x()\n", Text("Split into 2 'if' statements", "if a:\n    if b:\n        x()\n")),
        ("if(a ¦and b):\n    x()\n", Text("Split into 2 'if' statements", "if a:\n    if b:\n        x()\n")),
        (
            "if (a\n        == 1 ¦and f(\n            b)):\n    x()\n",
            Text("Split into 2 'if' statements", "if (a\n        == 1):\n    if f(\n            b):\n        x()\n"),
        ),
        (
            "if a == \\\n        1 ¦and b:\n    x()\n",
            Text("Split into 2 'if' statements", "if a == \\\n        1:\n    if b:\n        x()\n"),
        ),
        (
            "if a ¦and b:\n    x = \"\"\"\n    one\n\"\"\"\n    y(f'''\n  {x}\n''')\n",
            Text(
                "Split into 2 'if' statements",
                "if a:\n    if b:\n        x = \"\"\"\n    one\n\"\"\"\n        y(f'''\n  {x}\n''')\n",
            ),
        ),
        (
            "if a ¦and b:  # why\n    # first\n    x()  # note\n\n    # last\n# next\nz()\n",
            Text(
                "Split into 2 'if' statements",
                "if a:\n    if b:  # why\n        # first\n        x()  # note\n\n        # last\n# next\nz()\n",
            ),
        ),
        (
            "if a ¦or b:  # why\n    x()  # note\n    # last\n# next\nz()\n",
            Text(
                "Split into 2 'if' statements",
                "if a:  # why\n    x()  # note\n    # last\nelif b:  # why\n    x()  # note\n    # last\n# next\nz()\n",
            ),
        ),
        ("if a ¦and b: x()", Text("Split into 2 'if' statements", "if a:\n    if b: x()")),
        ("if a ¦or b: x()", Text("Split into 2 'if' statements", "if a: x()\nelif b: x()")),
        (
            "def f():\n\tif a ¦and b:\n\t\tx()",
            Text("Split into 2 'if' statements", "def f():\n\tif a:\n\t\tif b:\n\t\t\tx()"),
        ),
        ("if a ¦and b:\n    x()\nelse:\n    y()\n", Titles("S", &[])),
        ("if a ¦and b:\n    x()\nelif c:\n    y()\n", Titles("S", &[])),
        ("if a ¦and b or c:\n    x()\n", Titles("S", &[])),
        ("if a ¦or b if c else d:\n    x()\n", Titles("S", &[])),
        ("if x := a ¦or b:\n    x()\n", Titles("S", &[])),
        ("if not (a ¦and b):\n    x()\n", Titles("S", &[])),
        ("if f(a ¦and b):\n    x()\n", Titles("S", &[])),
        ("def f():\n    if a ¦or b:\n        global x\n        x = 1\n", Titles("S", &[])),
        ("def f():\n    if a ¦or b:\n        nonlocal x\n        x = 1\n", Titles("S", &[])),
        (
            "def f():\n    if a ¦and b:\n        global x\n        x = 1\n",
            Titles("S", &["Split into 2 'if' statements"]),
        ),
        (
            "if a ¦or b:\n    def f():\n        global x\n        x = 1\n",
            Titles("S", &["Split into 2 'if' statements"]),
        ),
        ("if a ¦and b: \\\nx()\n", Titles("S", &[])),
        ("if ¦a and b:\n    x()\n", Titles("S", &[])),
        ("while a ¦and b:\n    x()\n", Titles("S", &[])),
        ("if a:\n    x = a ¦and b\n", Titles("S", &[])),
        ("if (a  # one\n        ¦and b):\n    x()\n", Titles("S", &[])),
        (
            "¦if a:\n    if b:\n        x()\n        y()\nz()\n",
            Text("Join two 'if' statements", "if a and b:\n    x()\n    y()\nz()\n"),
        ),
        (
            "if a:\n    if b¦:\n        x()\n        y()\nz()\n",
            Text("Join two 'if' statements", "if a and b:\n    x()\n    y()\nz()\n"),
        ),
        (
            "if a:¦\n    if b:\n        x()\n        y()\nz()\n",
            Text("Join two 'if' statements", "if a and b:\n    x()\n    y()\nz()\n"),
        ),
        (
            "if a:\n    if b:¦\n        x()\n        y()\nz()\n",
            Text("Join two 'if' statements", "if a and b:\n    x()\n    y()\nz()\n"),
        ),
        ("if a:\n    if b:  # w¦hy\n        x()\n", Text("Join two 'if' statements", "if a and b:  # why\n    x()\n")),
        ("if a:\n    if b:\n        ¦x()\n", Titles("S", &[])),
        ("if a:\n    if b: x¦()\n", Titles("S", &[])),
        (
            "¦if a or b:\n    if c or d:\n        x()\n",
            Text("Join two 'if' statements", "if (a or b) and (c or d):\n    x()\n"),
        ),
        (
            "¦if a and b:\n    if not c:\n        x()\n",
            Text("Join two 'if' statements", "if a and b and not c:\n    x()\n"),
        ),
        (
            "¦if x := a:\n    if b if c else d:\n        x()\n",
            Text("Join two 'if' statements", "if (x := a) and (b if c else d):\n    x()\n"),
        ),
        (
            "¦if (a or b):\n    if(c):\n        x()\n",
            Text("Join two 'if' statements", "if (a or b) and (c):\n    x()\n"),
        ),
        (
            "if a:\n    ¦if b:\n        if c:\n            x()\n",
            Text("Join two 'if' statements", "if a:\n    if b and c:\n        x()\n"),
        ),
        (
            "if a:\n    x()\n¦elif b:\n    if c:\n        y()\n",
            Text("Join two 'if' statements", "if a:\n    x()\nelif b and c:\n    y()\n"),
        ),
        (
            "¦if a:\n\n    if b:  # why\n        x = \"\"\"\n        one\n\"\"\"\n        # last\n# next\n",
            Text(
                "Join two 'if' statements",
                "if a and b:  # why\n    x = \"\"\"\n        one\n\"\"\"\n    # last\n# next\n",
            ),
        ),
        ("¦if a:\n    if b: x()\n", Text("Join two 'if' statements", "if a and b: x()\n")),
        ("¦if a:\n    if b:\n        x()\n    y()\n", Titles("S", &[])),
        ("¦if a:\n    y()\n    if b:\n        x()\n", Titles("S", &[])),
        ("¦if a:\n    if b:\n        x()\n    else:\n        y()\n", Titles("S", &[])),
        ("¦if a:\n    if b:\n        x()\nelse:\n    y()\n", Titles("S", &[])),
        ("¦if a:\n    if b:\n        x()\nelif c:\n    y()\n", Titles("S", &[])),
        ("¦if a:\n    while b:\n        x()\n", Titles("S", &[])),
        ("¦if a:  # why\n    if b:\n        x()\n", Titles("S", &[])),
        ("¦if a:\n    # why\n    if b:\n        x()\n", Titles("S", &[])),
        ("if a ¦and b:\n    x()\n", Titles("S", &["Split into 2 'if' statements"])),
    ]);
}

#[test]
fn dict_literals_and_constructors() {
    check(&[
        ("x = {¦'a': 3, 'b': 5}\n", Titles("Convert dict ", &["Convert dict literal to dict constructor"])),
        ("x = {¦'a': 3, 'b': 5}\n", Text("Convert dict ", "x = dict(a=3, b=5)\n")),
        ("x = {\"a\": 3¦, u\"b\" : [1, 2],}\n", Titles("Convert dict ", &["Convert dict literal to dict constructor"])),
        ("x = {\"a\": 3¦, u\"b\" : [1, 2],}\n", Text("Convert dict ", "x = dict(a=3, b=[1, 2],)\n")),
        ("x = {¦}\n", Titles("Convert dict ", &["Convert dict literal to dict constructor"])),
        ("x = {¦}\n", Text("Convert dict ", "x = dict()\n")),
        ("x = {'a':1}¦\n", Titles("Convert dict ", &["Convert dict literal to dict constructor"])),
        ("x = {'a':1}¦\n", Text("Convert dict ", "x = dict(a=1)\n")),
        (
            "x = {¦'a': b if c else d, 'e': lambda f: f}\n",
            Titles("Convert dict ", &["Convert dict literal to dict constructor"]),
        ),
        (
            "x = {¦'a': b if c else d, 'e': lambda f: f}\n",
            Text("Convert dict ", "x = dict(a=b if c else d, e=lambda f: f)\n"),
        ),
        (
            "x = {¦'match': 1, '_': 2, 'ключ': 3}\n",
            Titles("Convert dict ", &["Convert dict literal to dict constructor"]),
        ),
        ("x = {¦'match': 1, '_': 2, 'ключ': 3}\n", Text("Convert dict ", "x = dict(match=1, _=2, ключ=3)\n")),
        ("def f():\n    return{¦'a': 1}\n", Titles("Convert dict ", &["Convert dict literal to dict constructor"])),
        ("def f():\n    return{¦'a': 1}\n", Text("Convert dict ", "def f():\n    return dict(a=1)\n")),
        ("x = f\"{ {¦'a': 1} }\"\n", Titles("Convert dict ", &["Convert dict literal to dict constructor"])),
        ("x = f\"{ {¦'a': 1} }\"\n", Text("Convert dict ", "x = f\"{ dict(a=1) }\"\n")),
        (
            "x = {\n    ¦'a': 1,  # one: 1\n    # two\n    'b':  # why\n        2,\n}\n",
            Text("Convert dict ", "x = dict(\n    a=1,  # one: 1\n    # two\n    b=  # why\n        2,\n)\n"),
        ),
        ("x = {¦a: 1}\n", Titles("Convert dict ", &[])),
        ("x = {¦1: 1}\n", Titles("Convert dict ", &[])),
        ("x = {¦'a': 1, **b}\n", Titles("Convert dict ", &[])),
        ("x = {¦'a b': 1}\n", Titles("Convert dict ", &[])),
        ("x = {¦'': 1}\n", Titles("Convert dict ", &[])),
        ("x = {¦'1a': 1}\n", Titles("Convert dict ", &[])),
        ("x = {¦'class': 1}\n", Titles("Convert dict ", &[])),
        ("x = {¦'None': 1}\n", Titles("Convert dict ", &[])),
        ("x = {¦'__debug__': 1}\n", Titles("Convert dict ", &[])),
        ("x = {¦b'a': 1}\n", Titles("Convert dict ", &[])),
        ("x = {¦f'a': 1}\n", Titles("Convert dict ", &[])),
        ("x = {¦'a' 'b': 1}\n", Titles("Convert dict ", &[])),
        ("x = {¦'\\x61': 1}\n", Titles("Convert dict ", &[])),
        ("x = {¦'a': 1, 'a': 2}\n", Titles("Convert dict ", &[])),
        ("x = {¦'a': k for k in b}\n", Titles("Convert dict ", &[])),
        ("x = {¦'a', 'b'}\n", Titles("Convert dict ", &[])),
        ("x = {¦'a': 1, 'b'}\n", Titles("Convert dict ", &[])),
        ("x = {¦'a': }\n", Titles("Convert dict ", &[])),
        ("x = {¦'ﬁ': 1}\n", Titles("Convert dict ", &[])),
        ("match x:\n    case {¦'a': 1}:\n        pass\n", Titles("Convert dict ", &[])),
        ("x = dict(¦a=3, b=5)\n", Titles("Convert dict ", &["Convert dict constructor to dict literal"])),
        ("x = dict(¦a=3, b=5)\n", Text("Convert dict ", "x = {'a': 3, 'b': 5}\n")),
        ("x = di¦ct(a = 3, b= [1, 2],)\n", Titles("Convert dict ", &["Convert dict constructor to dict literal"])),
        ("x = di¦ct(a = 3, b= [1, 2],)\n", Text("Convert dict ", "x = {'a': 3, 'b': [1, 2],}\n")),
        ("x = dict(¦)\n", Titles("Convert dict ", &["Convert dict constructor to dict literal"])),
        ("x = dict(¦)\n", Text("Convert dict ", "x = {}\n")),
        ("x = f(dict(a=1)¦)\n", Titles("Convert dict ", &["Convert dict constructor to dict literal"])),
        ("x = f(dict(a=1)¦)\n", Text("Convert dict ", "x = f({'a': 1})\n")),
        ("x = dict (¦a=(yield), b=not c)\n", Titles("Convert dict ", &["Convert dict constructor to dict literal"])),
        ("x = dict (¦a=(yield), b=not c)\n", Text("Convert dict ", "x = {'a': (yield), 'b': not c}\n")),
        ("x = dict(¦ﬁ=1)\n", Absent("Convert dict ")),
        (
            "x = dict(\n    ¦a=1,  # one=1\n    # two\n    b  # why\n    =2,\n)\n",
            Text("Convert dict ", "x = {\n    'a': 1,  # one=1\n    # two\n    'b'  # why\n    : 2,\n}\n"),
        ),
        ("x = dict(¦a)\n", Titles("Convert dict ", &[])),
        ("x = dict(¦a, b=1)\n", Titles("Convert dict ", &[])),
        ("x = dict(¦**a)\n", Titles("Convert dict ", &[])),
        ("x = dict(¦a=1, **b)\n", Titles("Convert dict ", &[])),
        ("x = dict(¦a=1 for b in c)\n", Titles("Convert dict ", &[])),
        ("x = dict(¦a=)\n", Titles("Convert dict ", &[])),
        ("x = dict(a=1¦\n", Titles("Convert dict ", &[])),
        ("x = o.dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("x = dict(a=f(¦1))\n", Titles("Convert dict ", &[])),
        ("x = (dict  # why\n     (¦a=1))\n", Titles("Convert dict ", &[])),
        ("x = f'{dict(¦a=1)}'\n", Titles("Convert dict ", &[])),
        ("match x:\n    case dict(¦a=1):\n        pass\n", Titles("Convert dict ", &[])),
        (
            "x = {'a': dict(¦b=1)}\n",
            Titles(
                "Convert dict ",
                &["Convert dict constructor to dict literal", "Convert dict literal to dict constructor"],
            ),
        ),
        ("x = {'a': {¦'b': 1}}\n", Text("Convert dict ", "x = {'a': dict(b=1)}\n")),
        ("def dict(**k): pass\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("def dict(**k): pass\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("class dict: pass\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("class dict: pass\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("type dict = int\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("type dict = int\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("dict = f\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("dict = f\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("a = dict = f\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("a = dict = f\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("a, (dict, *b) = f\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("a, (dict, *b) = f\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("dict: type = f\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("dict: type = f\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("dict += f\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("dict += f\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("(dict := f)\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("(dict := f)\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("import dict\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("import dict\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("import dict.a\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("import dict.a\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("from m import a, dict\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("from m import a, dict\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("from m import a as dict\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("from m import a as dict\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("for dict in m: pass\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("for dict in m: pass\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("with m as dict: pass\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("with m as dict: pass\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("with m as (a, dict): pass\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("with m as (a, dict): pass\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("try: pass\nexcept E as dict: pass\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("try: pass\nexcept E as dict: pass\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("match m:\n    case dict: pass\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("match m:\n    case dict: pass\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("match m:\n    case [a, *dict]: pass\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("match m:\n    case [a, *dict]: pass\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("match m:\n    case {'a': 1, **dict}: pass\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("match m:\n    case {'a': 1, **dict}: pass\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("match m:\n    case a as dict: pass\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("match m:\n    case a as dict: pass\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("def f(dict): pass\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("def f(dict): pass\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("def f(*dict): pass\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("def f(*dict): pass\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("def f(dict: type = int): pass\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("def f(dict: type = int): pass\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("lambda dict: 1\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("lambda dict: 1\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        ("def f[dict](): pass\nx = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        ("def f[dict](): pass\nx = dict(¦a=1)\n", Titles("Convert dict ", &[])),
        (
            "def f(a=dict, *, b: type = dict) -> dict: pass\nx = {¦'a': 1}\n",
            Titles("Convert dict ", &["Convert dict literal to dict constructor"]),
        ),
        (
            "def f(a=dict, *, b: type = dict) -> dict: pass\nx = dict(¦a=1)\n",
            Titles("Convert dict ", &["Convert dict constructor to dict literal"]),
        ),
        ("lambda a=dict: a\nx = {¦'a': 1}\n", Titles("Convert dict ", &["Convert dict literal to dict constructor"])),
        ("lambda a=dict: a\nx = dict(¦a=1)\n", Titles("Convert dict ", &["Convert dict constructor to dict literal"])),
        ("a = dict\nx = {¦'a': 1}\n", Titles("Convert dict ", &["Convert dict literal to dict constructor"])),
        ("a = dict\nx = dict(¦a=1)\n", Titles("Convert dict ", &["Convert dict constructor to dict literal"])),
        ("a: dict = dict(b)\nx = {¦'a': 1}\n", Titles("Convert dict ", &["Convert dict literal to dict constructor"])),
        ("a: dict = dict(b)\nx = dict(¦a=1)\n", Titles("Convert dict ", &["Convert dict constructor to dict literal"])),
        ("a = b[dict]\nx = {¦'a': 1}\n", Titles("Convert dict ", &["Convert dict literal to dict constructor"])),
        ("a = b[dict]\nx = dict(¦a=1)\n", Titles("Convert dict ", &["Convert dict constructor to dict literal"])),
        ("f(dict=1, a=dict)\nx = {¦'a': 1}\n", Titles("Convert dict ", &["Convert dict literal to dict constructor"])),
        ("f(dict=1, a=dict)\nx = dict(¦a=1)\n", Titles("Convert dict ", &["Convert dict constructor to dict literal"])),
        ("a.dict = dict\nx = {¦'a': 1}\n", Titles("Convert dict ", &["Convert dict literal to dict constructor"])),
        ("a.dict = dict\nx = dict(¦a=1)\n", Titles("Convert dict ", &["Convert dict constructor to dict literal"])),
        ("import a.dict\nx = {¦'a': 1}\n", Titles("Convert dict ", &["Convert dict literal to dict constructor"])),
        ("import a.dict\nx = dict(¦a=1)\n", Titles("Convert dict ", &["Convert dict constructor to dict literal"])),
        (
            "from a.dict import b\nx = {¦'a': 1}\n",
            Titles("Convert dict ", &["Convert dict literal to dict constructor"]),
        ),
        (
            "from a.dict import b\nx = dict(¦a=1)\n",
            Titles("Convert dict ", &["Convert dict constructor to dict literal"]),
        ),
        ("from dict import b\nx = {¦'a': 1}\n", Titles("Convert dict ", &["Convert dict literal to dict constructor"])),
        (
            "from dict import b\nx = dict(¦a=1)\n",
            Titles("Convert dict ", &["Convert dict constructor to dict literal"]),
        ),
        (
            "from a import dict as b\nx = {¦'a': 1}\n",
            Titles("Convert dict ", &["Convert dict literal to dict constructor"]),
        ),
        (
            "from a import dict as b\nx = dict(¦a=1)\n",
            Titles("Convert dict ", &["Convert dict constructor to dict literal"]),
        ),
        (
            "for a in dict: pass\nx = {¦'a': 1}\n",
            Titles("Convert dict ", &["Convert dict literal to dict constructor"]),
        ),
        (
            "for a in dict: pass\nx = dict(¦a=1)\n",
            Titles("Convert dict ", &["Convert dict constructor to dict literal"]),
        ),
        (
            "[dict for a in (b, dict)]\nx = {¦'a': 1}\n",
            Titles("Convert dict ", &["Convert dict literal to dict constructor"]),
        ),
        (
            "[dict for a in (b, dict)]\nx = dict(¦a=1)\n",
            Titles("Convert dict ", &["Convert dict constructor to dict literal"]),
        ),
        (
            "match m:\n    case dict(): pass\nx = {¦'a': 1}\n",
            Titles("Convert dict ", &["Convert dict literal to dict constructor"]),
        ),
        (
            "match m:\n    case dict(): pass\nx = dict(¦a=1)\n",
            Titles("Convert dict ", &["Convert dict constructor to dict literal"]),
        ),
        (
            "match m:\n    case a(dict=1): pass\nx = {¦'a': 1}\n",
            Titles("Convert dict ", &["Convert dict literal to dict constructor"]),
        ),
        (
            "match m:\n    case a(dict=1): pass\nx = dict(¦a=1)\n",
            Titles("Convert dict ", &["Convert dict constructor to dict literal"]),
        ),
        (
            "class A:\n    def dict(self):\n        return {¦'a': 1}\n",
            Text("Convert dict ", "class A:\n    def dict(self):\n        return dict(a=1)\n"),
        ),
        (
            "class A:\n    def dict(self):\n        return {'a': 1}\nb = {¦'a': 1}\n",
            Titles("Convert dict ", &["Convert dict literal to dict constructor"]),
        ),
        ("class A:\n    def dict(self):\n        return {'a': 1}\n    b = {¦'a': 1}\n", Titles("Convert dict ", &[])),
        (
            "class A:\n    def dict(self):\n        return {'a': 1}\n    def f(self, b={¦'a': 1}): pass\n",
            Titles("Convert dict ", &[]),
        ),
        (
            "class A:\n    def dict(self):\n        return {'a': 1}\n    f = lambda b={¦'a': 1}: b\n",
            Titles("Convert dict ", &[]),
        ),
        (
            "class A:\n    def dict(self):\n        return {'a': 1}\n    f = lambda: {¦'a': 1}\n",
            Titles("Convert dict ", &["Convert dict literal to dict constructor"]),
        ),
        ("class A:\n    def f(self):\n        return {¦'__a': 1}\n", Titles("Convert dict ", &[])),
        ("class A:\n    def f(self):\n        return dict(¦__a=1)\n", Titles("Convert dict ", &[])),
        (
            "class A:\n    def f(self):\n        return {¦'__a__': 1}\n",
            Titles("Convert dict ", &["Convert dict literal to dict constructor"]),
        ),
        ("x = {¦'__a': 1}\n", Titles("Convert dict ", &["Convert dict literal to dict constructor"])),
    ]);
}

#[test]
fn a_lambda_becomes_a_function() {
    check(&[
        ("f = lam¦bda x: x + 1\n", Text("Convert lambda to function", "def f(x):\n    return x + 1\n")),
        ("f = ¦lambda: 1\n", Text("Convert lambda to function", "def f():\n    return 1\n")),
        ("f = lambda x: x¦", Text("Convert lambda to function", "def f(x):\n    return x")),
        (
            "f = ¦lambda a, *args, b=1, **kw: (a, b)\n",
            Text("Convert lambda to function", "def f(a, *args, b=1, **kw):\n    return (a, b)\n"),
        ),
        (
            "f = ¦lambda *, a: a if a else 0\n",
            Text("Convert lambda to function", "def f(*, a):\n    return a if a else 0\n"),
        ),
        (
            "class A:\n  g = 1\n  f = ¦lambda self: self.x  # note\n  h = 2\n",
            Text(
                "Convert lambda to function",
                "class A:\n  g = 1\n  def f(self):\n      return self.x  # note\n  h = 2\n",
            ),
        ),
        ("a.b = ¦lambda: 1\n", Text("Convert lambda to function", "def function():\n    return 1\na.b = function\n")),
        (
            "a = b = ¦lambda: 1\n",
            Text("Convert lambda to function", "def function():\n    return 1\na = b = function\n"),
        ),
        (
            "a, b = ¦lambda: 1, 2\n",
            Text("Convert lambda to function", "def function():\n    return 1\na, b = function, 2\n"),
        ),
        ("a = ¦lambda: 1,\n", Text("Convert lambda to function", "def function():\n    return 1\na = function,\n")),
        (
            "a: Callable[[], int] = ¦lambda: 1\n",
            Text("Convert lambda to function", "def function():\n    return 1\na: Callable[[], int] = function\n"),
        ),
        (
            "a = ¦lambda: 1; b()\n",
            Text("Convert lambda to function", "def function():\n    return 1\na = function; b()\n"),
        ),
        (
            "a = (  # why\n    ¦lambda: 1\n)\n",
            Text("Convert lambda to function", "def function():\n    return 1\na = (  # why\n    function\n)\n"),
        ),
        (
            "def f(users):\n    x()\n    return sorted(users, key=lambda u: ¦u.age)\n",
            Text(
                "Convert lambda to function",
                "def f(users):\n    x()\n    def function(u):\n        return u.age\n    return sorted(users, key=function)\n",
            ),
        ),
        (
            "@d(¦lambda x: x)\ndef f(): pass\n",
            Text("Convert lambda to function", "def function(x):\n    return x\n@d(function)\ndef f(): pass\n"),
        ),
        (
            "@d\ndef f(k=¦lambda x: x): pass\n",
            Text("Convert lambda to function", "def function(x):\n    return x\n@d\ndef f(k=function): pass\n"),
        ),
        (
            "if a:\n    b()\nelif any(map(¦lambda x: x, c)):\n    d()\n",
            Text(
                "Convert lambda to function",
                "def function(x):\n    return x\nif a:\n    b()\nelif any(map(function, c)):\n    d()\n",
            ),
        ),
        (
            "function = function1 = 0\na(¦lambda: 1)\n",
            Text(
                "Convert lambda to function",
                "function = function1 = 0\ndef function2():\n    return 1\na(function2)\n",
            ),
        ),
        (
            "f = lambda x: map(lambda y: ¦y, x)\n",
            Text("Convert lambda to function", "def function(y):\n    return y\nf = lambda x: map(function, x)\n"),
        ),
        (
            "f = lambda x: map(lambda y: y¦, x)\n",
            Text("Convert lambda to function", "def function(y):\n    return y\nf = lambda x: map(function, x)\n"),
        ),
        (
            "a(¦lambda x: x +\n  1)\n",
            Text("Convert lambda to function", "def function(x):\n    return (x +\n  1)\na(function)\n"),
        ),
        (
            "a(¦lambda x: [\n  x])\n",
            Text("Convert lambda to function", "def function(x):\n    return [\n  x]\na(function)\n"),
        ),
        ("[a(¦lambda: i) for i in b]\n", Absent("Convert lambda to function")),
        ("a(¦lambda: j for i, j in b)\n", Absent("Convert lambda to function")),
        ("[a(¦lambda k=i: k) for i in b]\n", Absent("Convert lambda to function")),
        ("f = lambda x: map(¦lambda y: x + y, z)\n", Absent("Convert lambda to function")),
        (
            "[sorted(g, key=¦lambda p: p.x) for g in b]\n",
            Text(
                "Convert lambda to function",
                "def function(p):\n    return p.x\n[sorted(g, key=function) for g in b]\n",
            ),
        ),
        ("class A:\n    x = [a(¦lambda: 1) for i in b]\n", Absent("Convert lambda to function")),
        ("class A:\n    x = a(¦lambda: 1)\n", Offered("Convert lambda to function")),
        (
            "class A:\n    def f(self):\n        return [a(¦lambda: 1) for i in b]\n",
            Offered("Convert lambda to function"),
        ),
        ("class C[T](a(¦lambda: T)):\n    pass\n", Absent("Convert lambda to function")),
        ("@d\ndef f[T](x: a(¦lambda: T)):\n    pass\n", Absent("Convert lambda to function")),
        ("class C[T](a(¦lambda: 1)):\n    pass\n", Offered("Convert lambda to function")),
        ("while a(¦lambda v=q: v):\n    x()\n", Absent("Convert lambda to function")),
        ("with a as b, c(¦lambda v=b: v):\n    x()\n", Absent("Convert lambda to function")),
        ("i = 1; a(¦lambda v=i: v)\n", Absent("Convert lambda to function")),
        ("a(n := 1, ¦lambda v=n: v)\n", Absent("Convert lambda to function")),
        ("a(¦lambda v=n: v) if (n := g()) else 0\n", Absent("Convert lambda to function")),
        ("a(¦lambda v=x.y: v) if x else 0\n", Absent("Convert lambda to function")),
        ("a(q.pop(), ¦lambda v=q[0]: v)\n", Absent("Convert lambda to function")),
        ("[¦lambda v=[]: v for i in b]\n", Absent("Convert lambda to function")),
        ("[¦lambda v=n: v for i in b]\n", Absent("Convert lambda to function")),
        ("for i in b:\n    a(¦lambda v=i: v)\n", Offered("Convert lambda to function")),
        ("while a(¦lambda v=1, w=None, x=True, y='s': v):\n    x()\n", Offered("Convert lambda to function")),
        ("while a(¦lambda v: v):\n    x()\n", Offered("Convert lambda to function")),
        ("h = lambda x: a(¦lambda u: u * k) if (k := g(x)) else 0\n", Absent("Convert lambda to function")),
        ("if n := a(¦lambda x: x):\n    b()\n", Offered("Convert lambda to function")),
        ("if a: f = ¦lambda: 1\n", Absent("Convert lambda to function")),
        ("def f(): return ¦lambda: 1\n", Absent("Convert lambda to function")),
        ("if a: \\\n  f = ¦lambda: 1\n", Absent("Convert lambda to function")),
        ("a(¦lambda x:  # why\n  x)\n", Absent("Convert lambda to function")),
        ("a(¦lambda x: [  # why\n  x])\n", Offered("Convert lambda to function")),
        ("f = ¦lambda: 1\n", Offered("Convert lambda to function")),
        ("¦f = lambda: 1\n", Absent("Convert lambda to function")),
    ]);
}

#[test]
fn a_comparison_flips() {
    check(&[
        ("if None ¦== x.y(1)[2]: pass", Text("Flip '", "if x.y(1)[2] == None: pass")),
        ("x = a | 1 ¦< -b ** 2", Text("Flip '", "x = -b ** 2 > a | 1")),
        ("if not a ¦< b and c: pass", Text("Flip '", "if not b > a and c: pass")),
        ("x = await a ¦== b if c else d", Text("Flip '", "x = b == await a if c else d")),
        ("f(key=a ¦< b, *c)", Text("Flip '", "f(key=b > a, *c)")),
        ("x = lambda: a ¦< b", Text("Flip '", "x = lambda: b > a")),
        ("(a < b) ¦== (c < d)", Text("Flip '", "(c < d) == (a < b)")),
        ("if ¦a < b: pass", Text("Flip '", "if b > a: pass")),
        ("if a < b¦: pass", Text("Flip '", "if b > a: pass")),
        ("if len(na¦me) < 3: pass", Text("Flip '", "if 3 > len(name): pass")),
        ("x = (a i¦n b) == c", Text("Flip '", "x = c == (a in b)")),
        ("f(a ¦< b) == c", Text("Flip '", "f(b > a) == c")),
        ("f(a < b) =¦= c", Text("Flip '", "c == f(a < b)")),
        ("x = (\n    a  # one\n    ¦< b  # two\n)", Text("Flip '", "x = (\n    b  # one\n    > a  # two\n)")),
        ("x = a \\\n    ¦< b", Text("Flip '", "x = b \\\n    > a")),
        ("x = f(\n    1,\n) ¦== '''é\n😀'''", Text("Flip '", "x = '''é\n😀''' == f(\n    1,\n)")),
        ("if(a)¦<b: pass", Text("Flip '", "if b>(a): pass")),
        ("x = 1 if a¦<(b)else 2", Text("Flip '", "x = 1 if (b)>a else 2")),
        ("x = 1 if é¦<(b)else 2", Text("Flip '", "x = 1 if (b)>é else 2")),
        ("if(a)¦<é: pass", Text("Flip '", "if é>(a): pass")),
        ("f'{a¦<{1}}'", Text("Flip '", "f'{ {1}>a}'")),
        ("total ¦== expected", Text("Flip '", "expected == total")),
        ("a ¦== {{}: 1}", Text("Flip '", "{{}: 1} == a")),
        ("if (n := len(a)) ¦> n // 2: pass", Absent("Flip '")),
        ("if n ¦!= f(n := 1): pass", Absent("Flip '")),
        ("if f(n=1) ¦!= n: pass", Text("Flip '", "if n != f(n=1): pass")),
        ("if (n := f()) ¦!= m.n: pass", Text("Flip '", "if m.n != (n := f()): pass")),
        ("while (chunk := read()) ¦!= b'': pass", Text("Flip '", "while b'' != (chunk := read()): pass")),
        ("f'{a ¦!= b!r:>5}'", Text("Flip '", "f'{b != a!r:>5}'")),
        ("f'{a ¦< b=}'", Absent("Flip '")),
        ("f'{f(a ¦< b)=}'", Absent("Flip '")),
        ("a ¦< b < c", Absent("Flip '")),
        ("a < b ¦< c", Absent("Flip '")),
        ("a ¦== b is c", Absent("Flip '")),
        ("a in b ¦== c", Absent("Flip '")),
        ("a ¦== b not in c", Absent("Flip '")),
        ("a ¦is b", Absent("Flip '")),
        ("a ¦not in b", Absent("Flip '")),
        ("a ¦+ b", Absent("Flip '")),
        ("x ¦= a < b", Absent("Flip '")),
        ("a ¦< ", Absent("Flip '")),
        ("a ¦== *b", Absent("Flip '")),
        ("a ¦<¦ b", Absent("Flip '")),
        ("s = 'a ¦< b'", Absent("Flip '")),
        ("# a ¦< b", Absent("Flip '")),
    ]);
}

#[test]
fn an_if_inverts() {
    check(&[
        ("¦if x:\n    a()\n", Text("Invert if statement", "if not x:\n    pass\nelse:\n    a()\n")),
        ("¦if not x:\n    a()\n", Text("Invert if statement", "if x:\n    pass\nelse:\n    a()\n")),
        ("¦if not not x:\n    a()\n", Text("Invert if statement", "if not x:\n    pass\nelse:\n    a()\n")),
        ("¦if not (a and b):\n    a()\n", Text("Invert if statement", "if a and b:\n    pass\nelse:\n    a()\n")),
        ("¦if (x):\n    a()\n", Text("Invert if statement", "if not x:\n    pass\nelse:\n    a()\n")),
        ("¦if not (a):\n    a()\n", Text("Invert if statement", "if a:\n    pass\nelse:\n    a()\n")),
        ("¦if not (a, b):\n    a()\n", Text("Invert if statement", "if (a, b):\n    pass\nelse:\n    a()\n")),
        (
            "¦if a or b if c else d:\n    a()\n",
            Text("Invert if statement", "if not (a or b if c else d):\n    pass\nelse:\n    a()\n"),
        ),
        (
            "¦if not a if c else d:\n    a()\n",
            Text("Invert if statement", "if not (not a if c else d):\n    pass\nelse:\n    a()\n"),
        ),
        (
            "¦if x := a or b:\n    a()\n",
            Text("Invert if statement", "if not (x := a or b):\n    pass\nelse:\n    a()\n"),
        ),
        (
            "¦if (x := a or b) and c:\n    a()\n",
            Text("Invert if statement", "if not (x := a or b) or not c:\n    pass\nelse:\n    a()\n"),
        ),
        (
            "¦if lambda: a or b:\n    a()\n",
            Text("Invert if statement", "if not (lambda: a or b):\n    pass\nelse:\n    a()\n"),
        ),
        ("¦if a == b:\n    a()\n", Text("Invert if statement", "if a != b:\n    pass\nelse:\n    a()\n")),
        ("¦if a != b:\n    a()\n", Text("Invert if statement", "if a == b:\n    pass\nelse:\n    a()\n")),
        ("¦if a < b:\n    a()\n", Text("Invert if statement", "if a >= b:\n    pass\nelse:\n    a()\n")),
        ("¦if a <= b:\n    a()\n", Text("Invert if statement", "if a > b:\n    pass\nelse:\n    a()\n")),
        ("¦if a > b:\n    a()\n", Text("Invert if statement", "if a <= b:\n    pass\nelse:\n    a()\n")),
        ("¦if a >= b:\n    a()\n", Text("Invert if statement", "if a < b:\n    pass\nelse:\n    a()\n")),
        ("¦if a is b:\n    a()\n", Text("Invert if statement", "if a is not b:\n    pass\nelse:\n    a()\n")),
        ("¦if a is not b:\n    a()\n", Text("Invert if statement", "if a is b:\n    pass\nelse:\n    a()\n")),
        ("¦if a in b:\n    a()\n", Text("Invert if statement", "if a not in b:\n    pass\nelse:\n    a()\n")),
        ("¦if a not in b:\n    a()\n", Text("Invert if statement", "if a in b:\n    pass\nelse:\n    a()\n")),
        ("¦if a is not None:\n    a()\n", Text("Invert if statement", "if a is None:\n    pass\nelse:\n    a()\n")),
        ("¦if a  ==  b:\n    a()\n", Text("Invert if statement", "if a  !=  b:\n    pass\nelse:\n    a()\n")),
        ("¦if a and b:\n    a()\n", Text("Invert if statement", "if not a or not b:\n    pass\nelse:\n    a()\n")),
        ("¦if a or b:\n    a()\n", Text("Invert if statement", "if not a and not b:\n    pass\nelse:\n    a()\n")),
        (
            "¦if a and b and c:\n    a()\n",
            Text("Invert if statement", "if not a or not b or not c:\n    pass\nelse:\n    a()\n"),
        ),
        (
            "¦if a or b or c:\n    a()\n",
            Text("Invert if statement", "if not a and not b and not c:\n    pass\nelse:\n    a()\n"),
        ),
        (
            "¦if a and b or c:\n    a()\n",
            Text("Invert if statement", "if (not a or not b) and not c:\n    pass\nelse:\n    a()\n"),
        ),
        (
            "¦if a or b and c:\n    a()\n",
            Text("Invert if statement", "if not a and (not b or not c):\n    pass\nelse:\n    a()\n"),
        ),
        (
            "¦if (a or b) and c:\n    a()\n",
            Text("Invert if statement", "if not a and not b or not c:\n    pass\nelse:\n    a()\n"),
        ),
        ("¦if not a and b:\n    a()\n", Text("Invert if statement", "if a or not b:\n    pass\nelse:\n    a()\n")),
        (
            "¦if a == b and c in d:\n    a()\n",
            Text("Invert if statement", "if a != b or c not in d:\n    pass\nelse:\n    a()\n"),
        ),
        (
            "¦if a != \"b or c\":\n    a()\n",
            Text("Invert if statement", "if a == \"b or c\":\n    pass\nelse:\n    a()\n"),
        ),
        ("¦if f(a or b):\n    a()\n", Text("Invert if statement", "if not f(a or b):\n    pass\nelse:\n    a()\n")),
        ("¦if a + b:\n    a()\n", Text("Invert if statement", "if not (a + b):\n    pass\nelse:\n    a()\n")),
        (
            "¦if a if b else c:\n    a()\n",
            Text("Invert if statement", "if not (a if b else c):\n    pass\nelse:\n    a()\n"),
        ),
        ("¦if a < b < c:\n    a()\n", Text("Invert if statement", "if not (a < b < c):\n    pass\nelse:\n    a()\n")),
        ("¦if not a == b:\n    a()\n", Text("Invert if statement", "if a == b:\n    pass\nelse:\n    a()\n")),
        ("¦if not x in y:\n    a()\n", Text("Invert if statement", "if x in y:\n    pass\nelse:\n    a()\n")),
        ("¦if a:\n    x = 1\n", Text("Invert if statement", "if not a:\n    pass\nelse:\n    x = 1\n")),
        ("¦if not x:\n    x = 1\n", Text("Invert if statement", "if x:\n    pass\nelse:\n    x = 1\n")),
        (
            "¦if a < b:\n    x = 1\nelse:\n    y = 2\n",
            Text("Invert if statement", "if a >= b:\n    y = 2\nelse:\n    x = 1\n"),
        ),
        (
            "def f():\n    if a:\n        if ¦b:\n            # inner then\n            x()\n        else:\n            y()\n",
            Text(
                "Invert if statement",
                "def f():\n    if a:\n        if not b:\n            y()\n        else:\n            # inner then\n            x()\n",
            ),
        ),
        (
            "¦if a:\n    # then comment\n    x = 1\nelse:\n    # else comment\n    y = 2\n",
            Text(
                "Invert if statement",
                "if not a:\n    # else comment\n    y = 2\nelse:\n    # then comment\n    x = 1\n",
            ),
        ),
        (
            "¦if a:\n    # note\n    x = 1\n",
            Text("Invert if statement", "if not a:\n    pass\nelse:\n    # note\n    x = 1\n"),
        ),
        (
            "¦if (a and b):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if not a or not b:\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if (a and\n        b):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if (not a or\n        not b):\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if a:  # why\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if not a:  # why\n    y()\nelse:\n    x()\n"),
        ),
        (
            "if a:\n    ¦x = 1\nelse:\n    y = 2\n",
            Text("Invert if statement", "if not a:\n    y = 2\nelse:\n    x = 1\n"),
        ),
        ("if a:\n    x = 1\n¦else:\n    y = 2\n", Absent("Invert if statement")),
        ("if a:\n    x = 1\nelse:\n    ¦y = 2\n", Absent("Invert if statement")),
        (
            "¦if (a\n        == b):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if (a\n        != b):\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if (\n    a\n    < b\n):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if (\n    a\n    >= b\n):\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if not (\n    a\n    and b\n):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if (\n    a\n    and b\n):\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if a and not (b\n        or c):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if not a or (b\n        or c):\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if (a\n        .b()):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if (not a\n        .b()):\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if (a == 'x'\n        'y'):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if (a != 'x'\n        'y'):\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if f(\n    a,\n):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if not f(\n    a,\n):\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if (f(\n    a,\n)):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if (not f(\n    a,\n)):\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if (a == \"\"\"\n\"\"\"):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if (a != \"\"\"\n\"\"\"):\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if a \\\n        == b:\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if a \\\n        != b:\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if a \\\n        and b == c:\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if not a \\\n        or b != c:\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if a and \\\n        b == c:\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if not a or \\\n        b != c:\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if (a == b \\\n):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if (a != b \\\n):\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if (a == b \\\n) and c:\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if (a != b \\\n) or not c:\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if not (a \\\n):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if (a \\\n):\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if a is \\\n    not b:\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if not (a is \\\n    not b):\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if a not \\\n    in b:\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if not (a not \\\n    in b):\n    y()\nelse:\n    x()\n"),
        ),
        ("¦if noté == b:\n    a()\n", Text("Invert if statement", "if noté != b:\n    pass\nelse:\n    a()\n")),
        (
            "¦if (noté\n    == b):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if (noté\n    != b):\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if(a == b):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if a != b:\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if(é == b):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if é != b:\n    y()\nelse:\n    x()\n"),
        ),
        (
            "¦if(a\n   == b):\n    x()\nelse:\n    y()\n",
            Text("Invert if statement", "if(a\n   != b):\n    y()\nelse:\n    x()\n"),
        ),
        ("¦if a:\n    x()\nelif b:\n    y()\nelse:\n    z()\n", Absent("Invert if statement")),
        ("y = a ¦if b else c\n", Absent("Invert if statement")),
        ("¦if a: x()\n", Absent("Invert if statement")),
        ("x = ¦1\n", Absent("Invert if statement")),
    ]);
}

#[test]
fn a_new_functions_name_is_selected_in_both_places() {
    let (text, found) = at_caret("a(lambda: ¦1)\n");
    let intention = found.iter().find(|i| i.title == "Convert lambda to function").unwrap();
    let done = apply(&text, intention);
    let also = intention.also.clone().unwrap();
    assert_eq!((also.start, intention.select.start), (4, 31));
    assert_eq!((&done[also], &done[intention.select.clone()]), ("function", "function"));
}
