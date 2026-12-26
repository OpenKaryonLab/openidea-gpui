//! External Documentation of Python names: the page of a built-in, a standard library name or a well-known package, and
//! what the imports of a file bind.

use std::collections::BTreeMap;

const PYTHON_LIBRARY: &str = "https://docs.python.org/3/library/";

/// Standard library modules, each on the page of its name.
const MODULES: &str = "\
    __future__ abc argparse array asyncio atexit base64 binascii bisect builtins calendar cmath codecs \
    collections collections.abc concurrent.futures configparser contextlib contextvars copy csv ctypes \
    dataclasses datetime decimal difflib dis email email.message email.parser enum errno faulthandler \
    fnmatch fractions functools gc getpass gettext glob graphlib gzip hashlib heapq hmac http http.client \
    http.server importlib importlib.metadata importlib.resources inspect io ipaddress itertools json keyword \
    locale logging logging.handlers marshal math mimetypes multiprocessing numbers operator os os.path \
    pathlib pickle platform pprint profile pstats queue random re secrets shutil signal site smtplib socket \
    sqlite3 ssl stat statistics string struct subprocess sys sysconfig tarfile tempfile textwrap threading \
    time timeit tkinter token tokenize tomllib trace traceback tracemalloc types typing unicodedata unittest \
    unittest.mock urllib urllib.error urllib.parse urllib.request uuid venv warnings wave weakref zipapp \
    zipfile zlib zoneinfo xml.etree.ElementTree";
/// Built-in types, in stdtypes.html; methods are `#Type.method`.
const TYPES: &str = "\
    bool bytearray bytes complex dict float frozenset int list memoryview object range set slice str tuple \
    type";
/// Built-in functions, in functions.html.
const FUNCTIONS: &str = "\
    abs aiter all anext any ascii bin breakpoint callable chr classmethod compile delattr dir divmod \
    enumerate eval exec filter format getattr globals hasattr hash help hex id input isinstance issubclass \
    iter len locals map max min next oct open ord pow print property repr reversed round setattr sorted \
    staticmethod sum super vars zip __import__";
/// Built-in exceptions, in exceptions.html.
const EXCEPTIONS: &str = "\
    BaseException BaseExceptionGroup Exception ExceptionGroup GeneratorExit KeyboardInterrupt SystemExit \
    StopIteration StopAsyncIteration ArithmeticError FloatingPointError OverflowError ZeroDivisionError \
    AssertionError AttributeError BufferError EOFError ImportError ModuleNotFoundError LookupError \
    IndexError KeyError MemoryError NameError UnboundLocalError OSError BlockingIOError ChildProcessError \
    ConnectionError BrokenPipeError ConnectionAbortedError ConnectionRefusedError ConnectionResetError \
    FileExistsError FileNotFoundError InterruptedError IsADirectoryError NotADirectoryError PermissionError \
    ProcessLookupError TimeoutError ReferenceError RuntimeError NotImplementedError RecursionError \
    SyntaxError IndentationError TabError SystemError TypeError ValueError UnicodeError UnicodeDecodeError \
    UnicodeEncodeError UnicodeTranslateError Warning DeprecationWarning PendingDeprecationWarning \
    RuntimeWarning SyntaxWarning UserWarning FutureWarning ImportWarning UnicodeWarning BytesWarning \
    ResourceWarning EncodingWarning";
/// Built-in constants, in constants.html.
const CONSTANTS: &str = "\
    None False True NotImplemented Ellipsis __debug__";

/// Packages with stable documentation addresses: the prefix, the page of a name and the page of the package itself.
const PACKAGES: [(&str, &str, &str); 18] = [
    (
        "numpy",
        "https://numpy.org/doc/stable/reference/generated/numpy.{name}.html",
        "https://numpy.org/doc/stable/reference/",
    ),
    (
        "pandas",
        "https://pandas.pydata.org/docs/reference/api/pandas.{name}.html",
        "https://pandas.pydata.org/docs/reference/",
    ),
    (
        "matplotlib",
        "https://matplotlib.org/stable/api/_as_gen/matplotlib.{name}.html",
        "https://matplotlib.org/stable/api/",
    ),
    (
        "matplotlib.pyplot",
        "https://matplotlib.org/stable/api/_as_gen/matplotlib.pyplot.{name}.html",
        "https://matplotlib.org/stable/api/pyplot_api.html",
    ),
    (
        "matplotlib.axes",
        "https://matplotlib.org/stable/api/_as_gen/matplotlib.axes.{name}.html",
        "https://matplotlib.org/stable/api/axes_api.html",
    ),
    (
        "scipy",
        "https://docs.scipy.org/doc/scipy/reference/generated/scipy.{name}.html",
        "https://docs.scipy.org/doc/scipy/reference/",
    ),
    (
        "flask",
        "https://flask.palletsprojects.com/en/stable/api/#flask.{name}",
        "https://flask.palletsprojects.com/en/stable/api/",
    ),
    (
        "django",
        "https://docs.djangoproject.com/en/stable/search/?q={qname}",
        "https://docs.djangoproject.com/en/stable/",
    ),
    (
        "requests",
        "https://requests.readthedocs.io/en/latest/api/#requests.{name}",
        "https://requests.readthedocs.io/en/latest/api/",
    ),
    (
        "pytest",
        "https://docs.pytest.org/en/stable/reference/reference.html#pytest.{name}",
        "https://docs.pytest.org/en/stable/reference/reference.html",
    ),
    ("sqlalchemy", "https://docs.sqlalchemy.org/en/20/search.html?q={qname}", "https://docs.sqlalchemy.org/en/20/"),
    (
        "fastapi",
        "https://fastapi.tiangolo.com/reference/fastapi/#fastapi.{name}",
        "https://fastapi.tiangolo.com/reference/",
    ),
    (
        "pydantic",
        "https://docs.pydantic.dev/latest/api/base_model/#pydantic.{name}",
        "https://docs.pydantic.dev/latest/api/",
    ),
    (
        "sklearn",
        "https://scikit-learn.org/stable/modules/generated/sklearn.{name}.html",
        "https://scikit-learn.org/stable/modules/classes.html",
    ),
    ("seaborn", "https://seaborn.pydata.org/generated/seaborn.{name}.html", "https://seaborn.pydata.org/api.html"),
    ("torch", "https://pytorch.org/docs/stable/generated/torch.{name}.html", "https://pytorch.org/docs/stable/"),
    (
        "click",
        "https://click.palletsprojects.com/en/stable/api/#click.{name}",
        "https://click.palletsprojects.com/en/stable/api/",
    ),
    ("httpx", "https://www.python-httpx.org/api/#httpx.{name}", "https://www.python-httpx.org/api/"),
];

fn has(words: &str, name: &str) -> bool {
    words.split_ascii_whitespace().any(|w| w == name)
}

/// Whether `prefix` is `name` or a dotted part it starts with.
fn covers(prefix: &str, name: &str) -> bool {
    name.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

fn is_name(word: &str) -> bool {
    word.starts_with(|c: char| c == '_' || c.is_alphabetic()) && word.chars().all(|c| c == '_' || c.is_alphanumeric())
}

/// Only web addresses are opened, whatever the settings of a project say.
fn web_url(url: String) -> Option<String> {
    let host = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let plain = host.starts_with(|c: char| c.is_alphanumeric() || c == '[') && !url.contains(char::is_whitespace);
    (plain && !url.contains(char::is_control)).then_some(url)
}

/// `template` with `{name}` (the part behind `prefix`), `{qname}` and `{module}` filled in.
fn expand(template: &str, qname: &str, prefix: &str) -> Option<String> {
    let name = qname[prefix.len()..].trim_start_matches('.');
    web_url(template.replace("{name}", name).replace("{qname}", qname).replace("{module}", prefix))
}

/// The user's mapping of the longest prefix.
fn mapped(qname: &str, mappings: &BTreeMap<String, String>) -> Option<String> {
    let mut found: Vec<(&str, &str)> = mappings
        .iter()
        .map(|(prefix, url)| (prefix.trim().trim_matches('.'), url.trim()))
        .filter(|(prefix, url)| !prefix.is_empty() && !url.is_empty() && covers(prefix, qname))
        .collect();
    found.sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.len()));
    found.into_iter().find_map(|(prefix, url)| expand(url, qname, prefix))
}

fn builtin(qname: &str) -> Option<String> {
    let first = qname.split('.').next().unwrap_or_default();
    let page = if has(CONSTANTS, qname) {
        format!("constants.html#{qname}")
    } else if has(EXCEPTIONS, first) {
        format!("exceptions.html#{qname}")
    } else if has(TYPES, first) {
        format!("stdtypes.html#{qname}")
    } else if has(FUNCTIONS, first) {
        format!("functions.html#{first}")
    } else {
        return None;
    };
    Some(format!("{PYTHON_LIBRARY}{page}"))
}

fn standard(qname: &str) -> Option<String> {
    let module = MODULES.split_ascii_whitespace().filter(|m| covers(m, qname)).max_by_key(|m| m.len())?;
    let page = format!("{PYTHON_LIBRARY}{}.html", module.to_ascii_lowercase());
    Some(if module == qname { page } else { format!("{page}#{qname}") })
}

fn package(qname: &str) -> Option<String> {
    let (prefix, template, root) = PACKAGES.iter().filter(|p| covers(p.0, qname)).max_by_key(|p| p.0.len())?;
    if *prefix == qname { Some((*root).to_owned()) } else { expand(template, qname, prefix) }
}

/// The documentation address of a qualified name or module (`dict.get`, `os.path.join`): the user's mappings (prefix to
/// address) first, then the standard library, then the known packages.
pub fn python_doc_url(name: &str, mappings: &BTreeMap<String, String>) -> Option<String> {
    let qname = name.trim().trim_matches('.');
    if !qname.split('.').all(is_name) {
        return None;
    }
    let bare = qname.strip_prefix("builtins.").unwrap_or(qname);
    mapped(qname, mappings)
        .or_else(|| mapped(bare, mappings))
        .or_else(|| builtin(bare))
        .or_else(|| standard(bare))
        .or_else(|| package(bare))
}

/// Every name an import binds with what it stands for, in order (`np` → `numpy`, `date` → `datetime.date`); relative ones
/// keep their dots (`.models.Order`).
pub fn python_imports(source: &str) -> Vec<(String, String)> {
    let code = |line: &str| line.split('#').next().unwrap_or_default().trim_end().to_owned();
    let renamed = |part: &str| -> Option<(String, Option<String>)> {
        let words: Vec<&str> = part.split_whitespace().collect();
        match words.as_slice() {
            [name] => Some(((*name).to_owned(), None)),
            [name, "as", alias] if is_name(alias) => Some(((*name).to_owned(), Some((*alias).to_owned()))),
            _ => None,
        }
    };
    let mut out = Vec::new();
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        if !["from", "import"]
            .iter()
            .any(|k| line.trim_start().strip_prefix(k).is_some_and(|rest| rest.starts_with([' ', '\t'])))
        {
            continue;
        }
        // `from m import a, \` + `b`, and names in parentheses: one statement.
        let mut text = code(line);
        while text.ends_with('\\') || (text.contains('(') && !text.contains(')')) {
            let Some(next) = lines.next() else { break };
            text = format!("{} {}", text.trim_end_matches('\\'), code(next));
        }
        let text = text.trim();
        if let Some((module, names)) = text.strip_prefix("from").and_then(|t| t.split_once(" import")) {
            let module = module.trim();
            for (name, alias) in names.replace(['(', ')'], " ").split(',').filter_map(renamed) {
                if is_name(&name) {
                    let dot = if module.ends_with('.') { "" } else { "." };
                    out.push((alias.unwrap_or_else(|| name.clone()), format!("{module}{dot}{name}")));
                }
            }
        } else if let Some(modules) = text.strip_prefix("import") {
            for (module, alias) in modules.split(',').filter_map(renamed) {
                if module.split('.').all(is_name) {
                    let root = module.split('.').next().unwrap_or_default().to_owned();
                    out.push(alias.map_or((root.clone(), root), |alias| (alias, module)));
                }
            }
        }
    }
    out
}

/// The dotted name that ends with the word at `at` (`np.array` in `np.array(…)`).
pub fn python_name_at(source: &str, at: usize) -> Option<&str> {
    let part = |c: char| c == '_' || c.is_alphanumeric();
    let (before, after) = (source.get(..at)?, source.get(at..)?);
    let end = at + after.find(|c| !part(c)).unwrap_or(after.len());
    let start_of =
        |text: &str| text.rfind(|c| !part(c)).map_or(0, |i| i + text[i..].chars().next().map_or(1, char::len_utf8));
    let mut start = start_of(before);
    while let Some(outer) = source[..start].strip_suffix('.') {
        let next = start_of(outer);
        if !is_name(&outer[next..]) {
            break;
        }
        start = next;
    }
    let name = &source[start..end];
    name.split('.').all(is_name).then_some(name)
}

impl crate::Syntax {
    /// The documentation address of the Python name at `caret`; none in a string or comment.
    pub fn python_doc_url_at(&self, source: &str, caret: usize, mappings: &BTreeMap<String, String>) -> Option<String> {
        let literal = self.analyze(&crate::LanguageId::new("python"), source, |_, tree, _| {
            let node = tree.root_node().descendant_for_byte_range(caret.saturating_sub(1), caret)?;
            let around = std::iter::successors(Some(node), |n| n.parent());
            let kinds = around.map(|n| n.kind()).find(|k| matches!(*k, "interpolation" | "string" | "comment"));
            Some(matches!(kinds, Some("string" | "comment")))
        });
        if literal == Some(true) {
            return None;
        }
        let name = python_name_at(source, caret)?;
        let (head, rest) = name.split_once('.').map_or((name, ""), |(head, rest)| (head, rest));
        // The last import of a name is the one that counts; a relative one is the project's own.
        let bound =
            python_imports(source).into_iter().rfind(|(local, target)| local == head && !target.starts_with('.'));
        match bound {
            Some((_, target)) if rest.is_empty() => python_doc_url(&target, mappings),
            Some((_, target)) => python_doc_url(&format!("{target}.{rest}"), mappings),
            // Without an import, `time.x` is a variable of the file: only built-ins are known by name.
            None => mapped(name, mappings).or_else(|| builtin(name)),
        }
    }
}

/// The name declared at `line`:`col` of `lines`, if other modules can import it: not a member, a local or a parameter.
fn importable_name(lines: &[&str], line: usize, col: usize) -> Option<String> {
    let indent_of = |text: &str| text.len() - text.trim_start().len();
    let text = *lines.get(line)?;
    let mut indent = indent_of(text);
    let rest = &text[indent..];
    let mut keyword = 0;
    for word in ["async ", "def ", "class ", "type "] {
        if let Some(after) = rest[keyword..].strip_prefix(word) {
            keyword = rest.len() - after.trim_start().len();
        }
    }
    let name: String = rest[keyword..].chars().take_while(|c| *c == '_' || c.is_alphanumeric()).collect();
    let after = rest[keyword + name.len()..].trim_start();
    let declares = keyword > 0 || after.starts_with(':') || (after.starts_with('=') && !after.starts_with("=="));
    if !is_name(&name) || !declares || col < indent || col > indent + keyword {
        return None;
    }
    // Blocks whose names are still the module's; the `__name__` one doesn't run on import.
    for outer in lines[..line].iter().rev() {
        let at = indent_of(outer);
        if indent == 0 {
            break;
        }
        if outer.trim().is_empty() || at >= indent || outer[at..].starts_with('#') {
            continue;
        }
        let word: String = outer[at..].chars().take_while(char::is_ascii_alphabetic).collect();
        let block = ["if", "elif", "else", "try", "except", "finally", "with"].contains(&word.as_str());
        if !block || (word == "if" && outer.contains("__name__")) {
            return None;
        }
        indent = at;
    }
    (indent == 0).then_some(name)
}

/// How the name at a caret is imported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PythonImport {
    Statement(String),
    /// The name is declared in a module whose dotted name is to be found.
    From {
        name: String,
    },
}

/// The import of the name at `caret` of `source`, declared at `line`:`col` (bytes) of the text `declared`; `own` when that
/// is the same file. None when it can't be imported by name.
pub fn python_import_of(
    source: &str,
    caret: usize,
    (declared, line, col): (&str, usize, usize),
    own: bool,
) -> Option<PythonImport> {
    let written = python_name_at(source, caret)?;
    let name = importable_name(&declared.lines().collect::<Vec<_>>(), line, col)?;
    let head = written.split('.').next()?;
    let mut targets: Vec<String> = Vec::new();
    // A declaration of this file is not what an import of the same name binds.
    for (_, target) in python_imports(source).into_iter().filter(|(local, _)| !own && local == head) {
        let target = format!("{target}{}", &written[head.len()..]);
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    let last = |n: &str| n.rsplit('.').next() == Some(name.as_str());
    // Another name at the declaration: the symbol is a module, or its module renames an import.
    let same = if targets.is_empty() { last(written) } else { targets.iter().any(|t| t.contains('.') && last(t)) };
    if !same {
        return None;
    }
    Some(match targets.as_slice() {
        [target] if !target.starts_with('.') => {
            PythonImport::Statement(format!("from {} import {name}", target.rsplit_once('.')?.0))
        }
        // Imported from one of several modules, or by a relative import: where it is declared tells.
        _ => PythonImport::From { name },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(name: &str) -> Option<String> {
        python_doc_url(name, &BTreeMap::new())
    }

    fn at(marked: &str) -> Option<String> {
        let caret = marked.find('|').unwrap();
        crate::Syntax::new().python_doc_url_at(&marked.replacen('|', "", 1), caret, &BTreeMap::new())
    }

    #[test]
    fn known_names_have_a_page() {
        let library = |page: &str| Some(format!("{PYTHON_LIBRARY}{page}"));
        for (name, page) in [
            ("json.loads", "json.html#json.loads"),
            ("os.path.join", "os.path.html#os.path.join"),
            ("os", "os.html"),
            ("xml.etree.ElementTree.parse", "xml.etree.elementtree.html#xml.etree.ElementTree.parse"),
            ("dict.get", "stdtypes.html#dict.get"),
            ("print", "functions.html#print"),
            ("builtins.print", "functions.html#print"),
            ("ValueError", "exceptions.html#ValueError"),
            ("None", "constants.html#None"),
        ] {
            assert_eq!(url(name), library(page), "{name}");
        }
        assert_eq!(url("numpy.array").unwrap(), "https://numpy.org/doc/stable/reference/generated/numpy.array.html");
        assert_eq!(url("matplotlib.pyplot").unwrap(), "https://matplotlib.org/stable/api/pyplot_api.html");
        for name in ["jsonx.loads", "acme.shop", "", "a b", "1a"] {
            assert_eq!(url(name), None, "{name}");
        }
    }

    #[test]
    fn mappings_win_by_their_longest_prefix_and_open_only_web_pages() {
        let map = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
        let mappings: BTreeMap<String, String> = map(&[
            ("acme", "https://acme.dev/{qname}"),
            ("acme.shop.", "https://acme.dev/{module}#{name}"),
            ("json", "https://mirror.dev/{name}"),
            ("bad", "javascript:alert(1)"),
            ("file", "file:///etc/{name}"),
        ]);
        assert_eq!(python_doc_url("acme.User", &mappings).unwrap(), "https://acme.dev/acme.User");
        assert_eq!(python_doc_url("acme.shop.Order", &mappings).unwrap(), "https://acme.dev/acme.shop#Order");
        assert_eq!(python_doc_url("acmex.User", &mappings), None);
        assert_eq!(python_doc_url("json.loads", &mappings).unwrap(), "https://mirror.dev/loads");
        assert_eq!(python_doc_url("bad.x", &mappings), None);
        assert_eq!(python_doc_url("file.passwd", &mappings), None);
    }

    #[test]
    fn names_are_read_through_the_imports_of_the_file() {
        assert_eq!(at("import numpy as np\nnp.arr|ay(1)\n"), url("numpy.array"));
        assert_eq!(at("import numpy as np\nn|p.array(1)\n"), url("numpy"));
        assert_eq!(at("from datetime import (\n    date as d,  # day\n    time,\n)\nd|(1)\n"), url("datetime.date"));
        assert_eq!(at("import os, \\\n    json\njson.loads|(s)\n"), url("json.loads"));
        assert_eq!(at("|print(1)\n"), url("print"));
        assert_eq!(at("time = 1\ntime.x|\n"), None, "a variable of the file");
        assert_eq!(at("from .json import loads\nloads|(1)\n"), None, "the project's own");
        assert_eq!(at("x = 'pri|nt'\n"), None);
        assert_eq!(at("# pri|nt\n"), None);
        assert_eq!(at("x = f'{pri|nt}'\n"), url("print"));
    }

    fn import(source: &str, declared: &str, own: bool) -> Option<PythonImport> {
        let (caret, at) = (source.find('|').unwrap(), declared.find('|').unwrap());
        let line = declared[..at].matches('\n').count();
        let col = at - declared[..at].rfind('\n').map_or(0, |i| i + 1);
        python_import_of(&source.replacen('|', "", 1), caret, (&declared.replacen('|', "", 1), line, col), own)
    }

    #[test]
    fn the_import_statement_of_a_name() {
        let statement = |s: &str| Some(PythonImport::Statement(s.into()));
        let from = |name: &str| Some(PythonImport::From { name: name.into() });
        let def = "import a\n\ndef |total(x):\n    pass\n";
        assert_eq!(
            import("from shop.pricing import total\ntotal|(1)\n", def, false),
            statement("from shop.pricing import total")
        );
        assert_eq!(
            import("import shop.pricing as p\np.tot|al(1)\n", def, false),
            statement("from shop.pricing import total")
        );
        assert_eq!(import("from .pricing import total\ntotal|(1)\n", def, false), from("total"));
        assert_eq!(import("import a\n\ndef tot|al(x):\n    pass\n", def, true), from("total"));
        assert_eq!(import("import pricing\npri|cing\n", def, false), None, "a module");
        assert_eq!(
            import("from m import C\nC().run|()\n", "class C:\n    def |run(self): ...\n", false),
            None,
            "a member"
        );
        assert_eq!(import("LIMIT|\n", "try:\n    |LIMIT: int = 1\nexcept E:\n    pass\n", true), from("LIMIT"));
        assert_eq!(import("x|\n", "if __name__ == '__main__':\n    |x = 1\n", true), None);
        assert_eq!(import("x|\n", "def f(|x):\n    pass\n", true), None, "a parameter");
    }
}
