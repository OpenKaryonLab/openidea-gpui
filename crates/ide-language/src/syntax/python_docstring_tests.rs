use super::*;

fn render(text: &str) -> String {
    let page = |name: &str| crate::python_doc_url(name, &BTreeMap::new());
    python_docstring(text, &DocstringStyle { heading: &|h| h.to_owned(), page: &page })
}

fn check(cases: &[(&str, &str)]) {
    for (text, rendered) in cases {
        assert_eq!(render(text), *rendered, "{text}");
    }
}

#[test]
fn plain_markdown_and_code_stay_as_they_are() {
    for text in [
        "**Bold** with `code`, $x^2$, and a [link](https://example.com).\n",
        "Example:\n\n    Args:\n        x: value",
        "Usage:\n\n    :param x: value",
        "Usage:\n\n    .. note:: text",
        "Usage:\n\n    Parameters\n    ----------\n    x : int",
        "```python\nArgs:\n    x (int): value\n```",
        "Use `:class:`X`` here",
        "a: b\n\nSee: this\n",
    ] {
        assert_eq!(render(text), text);
    }
}

#[test]
fn fields_become_sections_with_their_types() {
    let text = "```python\ndef load(path: str) -> bytes\n```\n\nLoad a file.\n\n:param path: read it\n    in one go\n:type path: str\n:param int size: bytes\n:returns: file bytes\n:rtype: bytes\n:raises OSError: unreadable\n:note: Cached.\n\nMore.";
    let rendered = "```python\ndef load(path: str) -> bytes\n```\n\nLoad a file.\n\n#### Parameters\n\n- `path` (`str`): read it\n    in one go\n- `size` (`int`): bytes\n\n#### Returns\n\n- `bytes`: file bytes\n\n#### Raises\n\n- `OSError`: unreadable\n\n#### Note\n\nCached.\n\nMore.";
    check(&[
        (text, rendered),
        (
            "@param path: file\n@type path: str\n@return: contents",
            "#### Parameters\n\n- `path` (`str`): file\n\n#### Returns\n\ncontents",
        ),
        (":rtype: int", "#### Returns\n\n- `int`"),
    ]);
}

#[test]
fn google_sections() {
    check(&[
        (
            "Args:\n    path (str): file to read\n    strict (bool, optional): fail\n        on errors\n    *args, **kw: more\n\nReturns:\n    bytes: contents\n\nExamples:\n    >>> load(\"a\")\n    b\"\"",
            "#### Args\n\n- `path` (`str`): file to read\n- `strict` (`bool, optional`): fail\n    on errors\n- `*args`, `**kw`: more\n\n#### Returns\n\n- `bytes`: contents\n\n#### Examples\n\n```python\n>>> load(\"a\")\nb\"\"\n```",
        ),
        (
            "Methods:\n    connect(host, port): Connect.\n    query(sql):\n        Run it.",
            "#### Methods\n\n- `connect(host, port)`: Connect.\n- `query(sql)`: Run it.",
        ),
        (
            "Returns:\n    list[int]\n        values\n    dict[str, int] | None\n        mapping",
            "#### Returns\n\n- `list[int]`: values\n- `dict[str, int] | None`: mapping",
        ),
        ("Returns:\n    The contents of it.", "#### Returns\n\nThe contents of it."),
        ("Note:\n    Slow.", "#### Note\n\nSlow."),
    ]);
}

#[test]
fn numpy_sections_end_at_the_next_heading() {
    check(&[
        (
            "Parameters\n----------\npath : str\n    File to read.\nstrict : bool, optional\n    Fail.\n\nReturns\n-------\nbytes\n    Contents.\n",
            "#### Parameters\n\n- `path` (`str`): File to read.\n- `strict` (`bool, optional`): Fail.\n\n#### Returns\n\n- `bytes`: Contents.\n",
        ),
        (
            "Parameters\n----------\nx : int\n    Desc.\n\nHistory\n-------\nOlder.",
            "#### Parameters\n\n- `x` (`int`): Desc.\n\nHistory\n-------\nOlder.",
        ),
        (
            "Parameters\n----------\nx : int\n    Desc.\n\n.. note::\n    Careful.",
            "#### Parameters\n\n- `x` (`int`): Desc.\n\n#### Note\n\nCareful.",
        ),
    ]);
}

#[test]
fn directives_and_literal_blocks() {
    check(&[
        (".. warning:: Experimental.", "#### Warning\n\nExperimental."),
        (".. code-block:: python\n    :linenos:\n\n    data = 1", "```python\ndata = 1\n```"),
        (".. versionadded:: 3.1\n    Paths.", "#### Version Added\n\n3.1\n\nPaths."),
        ("Example::\n\n    load(\"a\")\n\nDone.", "Example:\n\n```\nload(\"a\")\n```\n\nDone."),
        (".. math:: c = 1\n    :name: eq", "```math\nc = 1\n```"),
        (".. unknown:: x", ".. unknown:: x"),
    ]);
}

#[test]
fn roles_link_to_known_pages() {
    check(&[
        ("See :func:`load`, :ref:`intro <label>` and :code:`x = 1`.", "See `load`, `intro` and `x = 1`."),
        ("A :nothing:`x`.", "A :nothing:`x`."),
        ("Call :func:`print()` now", "Call [`print()`](<https://docs.python.org/3/library/functions.html#print>) now"),
        (
            ":param x: a :class:`int`",
            "#### Parameters\n\n- `x`: a [`int`](<https://docs.python.org/3/library/stdtypes.html#int>)",
        ),
        (":cpp:class:`int`", "`int`"),
    ]);
}

#[test]
fn deep_nesting_ends() {
    let text: String = (0..40).map(|i| format!("{}Args:\n", " ".repeat(i))).collect();
    assert!(!render(&(text + &" ".repeat(41) + "x: y")).is_empty());
}
