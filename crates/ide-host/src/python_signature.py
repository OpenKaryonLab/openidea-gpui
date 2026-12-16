"""Change Signature for Python on top of rope.

Run by the IDE with the interpreter of the pylsp-rope environment: one JSON request on stdin,
one JSON answer on stdout. Nothing is written to disk. Unsaved editor buffers arrive in
`overlay` and rope reads them instead of the files; the answer carries the new text of every
file that changes.

rope finds the function, its calls and its overrides and renames parameters (it knows scopes).
The parameter list and the call arguments are rewritten here from the `ast`: rope's own
rewriting drops annotations, keyword-only markers and positional arguments after a removal.
"""

import ast
import bisect
import io
import json
import keyword
import os
import re
import sys
import tokenize

from rope.base import builtins, evaluate, libutils, pyobjects
from rope.base.change import ChangeContents
from rope.base.exceptions import RopeError
from rope.base.project import Project
from rope.base.resources import File
from rope.refactor import occurrences
from rope.refactor.change_signature import ChangeSignature
from rope.refactor.rename import Rename

OVERLAY = {}  # real path -> text (rope reads these instead of the files)
IGNORED = [
    "*.pyc", "*~", ".*", "__pycache__", "venv", "node_modules", "site-packages", "*.egg-info",
]
FSTRING = re.compile(r"""\b(?:[fF][rR]?|[rR][fF])["']""")
LINE_END = re.compile(r"\r\n|\n|\r")
TRANSPARENT = {"staticmethod", "classmethod", "abstractmethod", "override", "final", "overload"}


class Refused(Exception):
    """A request that can't be carried out; the message is shown to the user."""


class Skip(Exception):
    """A call that can't be rewritten; the message says why."""


def install_overlay(overlay):
    OVERLAY.update(overlay)
    read_bytes = File.read_bytes

    def patched(self):
        text = OVERLAY.get(self.real_path)
        if text is not None:
            return text.encode("utf-8")
        # a byte order mark would be a syntax error to `ast`; the IDE's text has none either
        data = read_bytes(self)
        return data[3:] if data.startswith(b"\xef\xbb\xbf") else data

    File.read_bytes = patched


class Src:
    """A file's text with the line tables `ast` positions need."""

    def __init__(self, text):
        self.text = text
        self.lines = [m for m in re.split(r"(?<=\n)", text) if m]
        self.starts = [0]
        for line in self.lines:
            self.starts.append(self.starts[-1] + len(line))

    def off(self, lineno, col):  # `ast` columns are UTF-8 byte offsets
        line = self.lines[lineno - 1] if lineno <= len(self.lines) else ""
        return self.starts[lineno - 1] + len(line.encode("utf-8")[:col].decode("utf-8", "ignore"))

    def span(self, node):
        return self.off(node.lineno, node.col_offset), self.off(node.end_lineno, node.end_col_offset)

    def pos(self, line, utf16_col):  # an LSP position to an offset
        text = self.lines[line] if line < len(self.lines) else ""
        units = 0
        for i, ch in enumerate(text):
            if units >= utf16_col:
                return self.starts[line] + i
            units += 2 if ord(ch) > 0xFFFF else 1
        return self.starts[line] + len(text.rstrip("\r\n"))

    def wrap(self, start, end, lo, hi):
        """Widens an expression's span over the parentheses around it, which `ast` leaves out."""
        while True:
            i, j = start - 1, end
            while i >= lo and self.text[i] in " \t\r\n\\":
                i -= 1
            while j < hi and self.text[j] in " \t\r\n\\":
                j += 1
            if not (i >= lo and j < hi and self.text[i] == "(" and self.text[j] == ")"):
                return start, end
            start, end = i, j + 1

    def line_of(self, offset):
        return bisect.bisect_right(self.starts, offset)

    def indent_at(self, offset):
        start = self.starts[self.line_of(offset) - 1]
        line = self.text[start:offset]
        return line[: len(line) - len(line.lstrip())]


class Row:
    """One entry of the parameter table: a parameter or the `/` and `*` markers."""

    def __init__(self, index, name, kind, text="", default="", annotation="", span=None):
        self.index, self.name, self.kind = index, name, kind
        self.text, self.default, self.annotation, self.span = text, default, annotation, span

    def base(self):
        return self.name.lstrip("*")

    def as_json(self):
        return {"name": self.name, "defaultValue": self.default, "originalIndex": self.index, "type": self.annotation}


class Def:
    def __init__(self, node, src):
        self.node, self.src = node, src
        a = node.args
        positional = a.posonlyargs + a.args
        defaults = [None] * (len(positional) - len(a.defaults)) + list(a.defaults)
        self.rows = []

        def add(arg, default, kind, stars=""):
            start, end = src.span(arg)
            name_end, size = start + len(arg.arg), len(src.text)
            annotation = value = ""
            if arg.annotation is not None:
                a_start, a_end = src.wrap(*src.span(arg.annotation), name_end, size)
                annotation, end = src.text[a_start:a_end], max(end, a_end)
            if default is not None:
                d_start, d_end = src.wrap(*src.span(default), name_end, size)
                value, end = src.text[d_start:d_end], max(end, d_end)
            text = stars + src.text[start:end]
            row = Row(len(self.rows), stars + arg.arg, kind, text, value, annotation, (start - len(stars), end))
            self.rows.append(row)

        for i, (arg, default) in enumerate(zip(positional, defaults)):
            add(arg, default, "posonly" if i < len(a.posonlyargs) else "normal")
            if a.posonlyargs and i == len(a.posonlyargs) - 1:
                self.rows.append(Row(len(self.rows), "/", "marker"))
        if a.vararg:
            add(a.vararg, None, "vararg", "*")
        elif a.kwonlyargs:
            self.rows.append(Row(len(self.rows), "*", "marker"))
        for arg, default in zip(a.kwonlyargs, a.kw_defaults):
            add(arg, default, "kwonly")
        if a.kwarg:
            add(a.kwarg, None, "kwarg", "**")
        self.name_offset = self._name_offset()

    def _name_offset(self):
        # `lineno` is the `def` line even when decorated
        start = self.src.off(self.node.lineno, self.node.col_offset)
        m = re.compile(r"(?:async\s+)?def\s+(\w+)").match(self.src.text, start)
        if not m:
            raise Refused("Cannot read the function header")
        return m.start(1)

    def decorators(self):
        names = []
        for d in self.node.decorator_list:
            d = d.func if isinstance(d, ast.Call) else d
            names.append(ast.unparse(d))
        return names

    def kind(self, in_class):
        if not in_class:
            return "function"
        names = {n.split(".")[-1] for n in self.decorators()}
        return "static" if "staticmethod" in names else "class" if "classmethod" in names else "method"

    def region(self, whole=False):
        """The text range between the parentheses, without the outer blanks and a trailing comma
        unless `whole`."""
        text = self.src.text
        i = self.name_offset + len(self.node.name)
        while text[i] != "(":  # PEP 695 `def f[T](…)`
            if text[i] == "[":
                depth = 0
                while True:
                    depth += {"[": 1, "]": -1}.get(text[i], 0)
                    i += 1
                    if depth == 0:
                        break
            elif text[i] in " \t\r\n\\":
                i += 1
            else:
                raise Refused("Cannot read the parameter list")
        open_at = i
        params = [r.span for r in self.rows if r.span]
        scan = max(e for _, e in params) if params else open_at + 1
        while text[scan] in " \t\r\n,/*\\":
            scan += 1
        if text[scan] != ")":
            raise Refused("Cannot read the parameter list (comments inside it?)")
        inner = text[open_at + 1 : scan]
        if "#" in inner:
            raise Refused("The parameter list contains comments; edit it by hand")
        if whole:
            return open_at + 1, scan
        end = scan
        while end > open_at + 1 and text[end - 1] in " \t\r\n\\":
            end -= 1
        if end > open_at + 1 and text[end - 1] == ",":
            end -= 1
        start = open_at + 1
        while start < end and text[start] in " \t\r\n\\":
            start += 1
        return start, end


def join_items(src, start, end, items):
    """Joins call arguments or parameters like the text they replace: one line or one per line."""
    if "\n" in src.text[start:end] and len(items) > 1:
        return (",\n" + src.indent_at(end - 1 if end > start else start)).join(items)
    return ", ".join(items)


def classify(rows):
    kinds = []
    slash = next((i for i, r in enumerate(rows) if r["name"] == "/"), None)
    star = False
    for i, r in enumerate(rows):
        n = r["name"]
        if n in ("/", "*"):
            kinds.append("marker")
            star = star or n == "*"
        elif n.startswith("**"):
            kinds.append("kwarg")
        elif n.startswith("*"):
            kinds.append("vararg")
            star = True
        elif star:
            kinds.append("kwonly")
        elif slash is not None and i < slash:
            kinds.append("posonly")
        else:
            kinds.append("normal")
    return kinds


def is_expression(text):
    """One expression that can stand as a default: no top-level comma, comment or assignment."""
    try:
        call = ast.parse(f"_({text}\n)", mode="eval").body
        tokens = list(tokenize.generate_tokens(io.StringIO(text).readline))
        ast.parse(f"def _(_={text}\n): pass")
    except (SyntaxError, tokenize.TokenError):
        return False
    return (
        isinstance(call, ast.Call) and len(call.args) == 1 and not call.keywords
        and not isinstance(call.args[0], ast.Starred)
        and not any(t.type == tokenize.COMMENT for t in tokens)
    )


def validate(rows, old, method_kind):
    if any(r["originalIndex"] >= len(old.rows) for r in rows):
        raise Refused("The parameter list changed since the dialog was opened")
    names = set()
    kinds = classify(rows)
    stars = [r["name"] for r in rows if r["name"] in ("*",) or (r["name"].startswith("*") and not r["name"].startswith("**"))]
    if len(stars) > 1:
        raise Refused("Only one '*' or '*args' parameter is allowed")
    if sum(r["name"] == "/" for r in rows) > 1:
        raise Refused("Only one '/' marker is allowed")
    for i, r in enumerate(rows):
        n = r["name"]
        if n in ("/", "*"):
            continue
        if n.startswith("*"):
            r["defaultValue"] = ""  # the dialog has no default field for these rows
        base = n.lstrip("*")
        if len(n) - len(base) > 2 or not base.isidentifier() or keyword.iskeyword(base):
            raise Refused(f"'{n}' is not a valid parameter name")
        if base in names:
            raise Refused(f"Duplicate parameter name '{base}'")
        names.add(base)
        if n.startswith("**") and i != len(rows) - 1:
            raise Refused("'**' parameter must be last")
    if rows and rows[0]["name"] == "/":
        raise Refused("'/' needs a parameter before it")
    slash = next((i for i, r in enumerate(rows) if r["name"] == "/"), None)
    if slash is not None and any(r["name"].startswith("*") for r in rows[:slash]):
        raise Refused("'/' must come before '*'")
    for i, r in enumerate(rows):
        if r["name"] == "*" and not any(k == "kwonly" for k in kinds[i:]):
            raise Refused("'*' needs a keyword-only parameter after it")
        if r["name"] == "/" and i > 0 and kinds[i - 1] == "marker":
            raise Refused("'/' needs a parameter before it")
    seen_default = False
    for r, k in zip(rows, kinds):
        if k in ("posonly", "normal"):
            if r["defaultValue"].strip():
                seen_default = True
            elif seen_default:
                raise Refused(f"Non-default parameter '{r['name']}' follows a parameter with a default value")
        if r["originalIndex"] < 0 and not r["defaultValue"].strip() and k in ("posonly", "normal", "kwonly"):
            raise Refused("Default value is not specified for a new parameter")
        if r["defaultValue"].strip():
            if not is_expression(r["defaultValue"].strip()):
                raise Refused(f"Default value of '{r['name']}' is not a valid expression")
    implicit = 0 if method_kind in ("function", "static") else 1
    for i in range(implicit):
        if not rows or rows[0]["originalIndex"] != 0 or rows[0]["name"] != old.rows[0].name:
            raise Refused(f"The first parameter '{old.rows[0].name}' of a method cannot be changed")
    return kinds


def param_text(row, old_row):
    if row["name"] in ("/", "*"):
        return row["name"]
    default = row["defaultValue"].strip()
    if old_row is not None and old_row.name == row["name"] and old_row.default.strip() == default:
        return old_row.text
    stars = row["name"][: len(row["name"]) - len(row["name"].lstrip("*"))]
    annotation = old_row.annotation if old_row is not None else ""
    out = row["name"]
    if annotation:
        out += ": " + annotation
    if default:
        out += (" = " if annotation else "=") + default
    return out


def definition_edit(d, rows):
    items = [param_text(r, d.rows[r["originalIndex"]] if r["originalIndex"] >= 0 else None) for r in rows]
    start, end = d.region(whole=not items)
    return start, end, join_items(d.src, start, end, items)


# ---------------------------------------------------------------- calls


class Arg:
    def __init__(self, value, raw, keyword=None):
        self.value, self.raw, self.keyword = value, raw, keyword


def call_parts(src, call):
    """The range between a call's parentheses and the span of every argument in it, wrapping
    parentheses included: (lo, hi, positional spans, [(keyword span, value span)])."""
    i = src.span(call.func)[1]
    while src.text[i] != "(":
        if src.text[i] == "#":
            i = src.text.index("\n", i)
        i += 1
    lo, hi = i + 1, src.span(call)[1] - 1
    positional = [src.wrap(*src.span(a), lo, hi) for a in call.args]
    keywords = []
    for k in call.keywords:
        start, end = src.span(k)
        after = src.text.index("=", start) + 1 if k.arg else start
        value = src.wrap(*src.span(k.value), after, hi)
        keywords.append(((start, max(end, value[1])), value))
    return lo, hi, positional, keywords


def read_call(call, src, parts, render, implicit, d):
    """Binds the arguments of `call` to the parameters of `d` (post-rename names). `render` gives
    a span's text with the calls inside it already rewritten."""
    if any(isinstance(a, ast.Starred) for a in call.args) or any(k.arg is None for k in call.keywords):
        raise Skip("uses * or ** unpacking")
    if len(call.args) == 1 and not call.keywords and isinstance(call.args[0], ast.GeneratorExp):
        s, e = src.span(call.args[0])
        if src.text[s] == "(" and src.span(call)[1] == e:
            raise Skip("passes a generator expression")
    positional = [r for r in d.rows if r.kind in ("posonly", "normal")][implicit:]
    named = {r.base(): r for r in d.rows if r.kind in ("normal", "kwonly")}
    has_varargs = any(r.kind == "vararg" for r in d.rows)
    has_kwargs = any(r.kind == "kwarg" for r in d.rows)
    _, _, spans, keyword_spans = parts
    bound, extras, kwextra = {}, [], []
    for i, span in enumerate(spans):
        arg = Arg(render(*span), None)
        if i < len(positional):
            bound[positional[i].index] = arg
        elif has_varargs:
            extras.append(arg)
        else:
            raise Skip("passes too many arguments")
    for k, (whole, value) in zip(call.keywords, keyword_spans):
        arg = Arg(render(*value), render(*whole), k.arg)
        row = named.get(k.arg)
        if row is not None:
            if row.index in bound:
                raise Skip("passes an argument twice")
            bound[row.index] = arg
        elif has_kwargs:
            kwextra.append(arg)
        else:
            raise Skip(f"passes an unknown keyword '{k.arg}'")
    items = [render(*span) for span in spans] + [render(*whole) for whole, _ in keyword_spans]
    return bound, extras, kwextra, items


def keyword_item(name, arg):
    return arg.raw if arg.raw is not None and arg.keyword == name else f"{name}={arg.value}"


def check_kinds(rows, kinds, old_rows, bound, extras, kwextra):
    """Refuses a call whose values a kept parameter can't take any more because its kind changed."""
    now = {r["originalIndex"]: k for r, k in zip(rows, kinds) if r["originalIndex"] >= 0}
    lost = [old_rows[i].name for i in bound if now.get(i) in ("vararg", "kwarg")]
    for kind, values in (("vararg", extras), ("kwarg", kwextra)):
        old = next((r for r in old_rows if r.kind == kind), None)
        if values and old is not None and old.index in now and now[old.index] != kind:
            lost.append(old.name)
    if lost:
        raise Skip(f"passes values that '{lost[0].lstrip('*')}' can't take after its kind changes")


def emit_call(rows, kinds, implicit, bound, extras, kwextra):
    items, in_order, skipped = [], True, 0
    # defaults of new parameters stand in for them while a later argument is still positional
    pending = []
    for r, k in zip(rows, kinds):
        base = r["name"].lstrip("*")
        fresh = r["originalIndex"] < 0
        arg = None if fresh else bound.get(r["originalIndex"])
        if k in ("posonly", "normal"):
            if skipped < implicit:
                skipped += 1
                continue
            if arg is None:
                if fresh and in_order:
                    pending.append(r["defaultValue"].strip())
                else:
                    in_order, pending = False, []
            elif in_order and arg.keyword is None:
                items += pending + [arg.value]
                pending = []
            elif arg.keyword is not None and k != "posonly":
                # passed by keyword before: it stays that way, and what follows can't be positional
                in_order, pending = False, []
                items.append(keyword_item(base, arg))
            elif k == "posonly":
                raise Skip(f"cannot pass '{base}' by keyword (positional-only)")
            else:
                items.append(keyword_item(base, arg))
        elif k == "vararg":
            if extras and not in_order:
                raise Skip("passes extra positional arguments after an omitted one")
            items += (pending if extras else []) + [a.value for a in extras]
            pending = []
        elif k == "kwonly":
            if arg is not None:
                items.append(keyword_item(base, arg))
        elif k == "kwarg":
            items += [keyword_item(a.keyword, a) for a in kwextra]
    return items


# ---------------------------------------------------------------- project


def override_rows(rows, base, own):
    """The new rows for an override: a default the dialog didn't change stays the override's own."""
    out = []
    for r in rows:
        i = r["originalIndex"]
        if i >= 0 and r["defaultValue"].strip() == base.rows[i].default.strip():
            r = dict(r, defaultValue=own.rows[i].default)
        out.append(r)
    return out


def shape(d):
    return [(r.kind, r.name) for r in d.rows]


def splice(text, lo, hi, found):
    """`text[lo:hi]` with the edits inside it applied; one inside another edit is already part of it."""
    out, pos = [], lo
    for start, end, new in sorted(found, key=lambda e: (e[0], -e[1])):
        if start < pos or end > hi:
            continue
        out += [text[pos:start], new]
        pos = end
    return "".join(out) + text[pos:hi]


def calls_of(tree):
    return [n for n in ast.walk(tree) if isinstance(n, ast.Call)]


def value_uses(src, tree):
    """End offsets of names and attributes that are read but not called."""
    called = {id(c.func) for c in calls_of(tree)}
    return {
        src.span(n)[1] for n in ast.walk(tree)
        if isinstance(n, (ast.Name, ast.Attribute)) and isinstance(n.ctx, ast.Load) and id(n) not in called
    }


def class_value_uses(tree, names):
    """(line, name) of the names of a class that are read without being called, subclassed or used as a receiver."""
    skip = {id(c.func) for c in calls_of(tree)}
    for n in ast.walk(tree):
        if isinstance(n, ast.ClassDef):
            skip |= {id(b) for b in n.bases}
        elif isinstance(n, ast.Attribute):
            skip.add(id(n.value))
    for n in ast.walk(tree):
        notes = [n.annotation] if isinstance(n, (ast.arg, ast.AnnAssign)) else [n.returns] if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)) else []
        for note in filter(None, notes):
            skip |= {id(x) for x in ast.walk(note)}
    return [
        (n.lineno, callee_name(n)) for n in ast.walk(tree)
        if isinstance(n, (ast.Name, ast.Attribute)) and isinstance(n.ctx, ast.Load) and id(n) not in skip and callee_name(n) in names
    ]


def passes_class(func):
    """`type(self).m(self)` and `self.__class__.m(self)` call through the class."""
    value = func.value if isinstance(func, ast.Attribute) else None
    if isinstance(value, ast.Call):
        return isinstance(value.func, ast.Name) and value.func.id == "type"
    return isinstance(value, ast.Attribute) and value.attr == "__class__"


def read_sites(project, req, names, ctor, fam):
    """The references a type-aware server reported, read before anything is renamed. Only those
    naming the function (or its class, or an import alias of either) count. Calls are kept by their
    position among the file's calls, which renames don't move."""
    calls, values = {}, []
    grouped = {}
    for site in req.get("sites", []):
        grouped.setdefault(site["path"], []).append(site)
    for path, found in grouped.items():
        src = Src(to_resource(project, path).read())
        try:
            tree = ast.parse(src.text)
        except SyntaxError:
            continue
        every = calls_of(tree)
        by_end = {src.span(c.func)[1]: i for i, c in enumerate(every)}
        uses = value_uses(src, tree)
        parents = parent_map(tree) if fam.all else {}
        for site in found:
            begin = src.pos(site["line"], site["col"])
            end = begin + site["len"]
            word = src.text[begin:end]
            reals = {word} | (set() if word in ASSIGNED else ALIASES.get(word, set()))  # `m = obj.run` is bound
            holder = enclosing(every[by_end[end]], parents, ast.ClassDef) if word == "cls" and end in by_end else None
            if ctor and (reals & fam.ctor or (holder is not None and holder.name in fam.all)):
                target = ctor  # constructs through the class's `__init__`
            elif reals & names:
                target = next(iter(reals & names))
            else:
                continue
            if end in by_end:
                calls.setdefault(path, {})[by_end[end]] = target == ctor
            elif end in uses and target != ctor:
                values.append((path, src.line_of(begin)))
    return calls, values


UNRESOLVED_CAP = 200


def parent_map(tree):
    return {id(child): node for node in ast.walk(tree) for child in ast.iter_child_nodes(node)}


def callee_name(func):
    return getattr(func, "attr", getattr(func, "id", None))


def base_name(base):
    """The class a base expression names: `Repo[User]` is `Repo`."""
    return callee_name(base.value if isinstance(base, ast.Subscript) else base)


ASSIGNED = set()  # the aliases that are made by an assignment
ALIASES = {}  # name -> the names it stands for anywhere in the project: `import x as y`, `y = x`, re-exports


def alias_table(trees):
    table = {}
    for tree in trees:
        for n in ast.walk(tree):
            if isinstance(n, (ast.Import, ast.ImportFrom)):
                for a in n.names:
                    if a.asname:
                        table.setdefault(a.asname, set()).add(a.name.split(".")[-1])
            elif isinstance(n, ast.Assign) and isinstance(n.value, (ast.Name, ast.Attribute)):
                for t in n.targets:
                    if isinstance(t, ast.Name):
                        table.setdefault(t.id, set()).add(callee_name(n.value))
                        ASSIGNED.add(t.id)
    grown = True
    while grown:
        grown = False
        for reals in table.values():
            more = set().union(*(table.get(r, set()) for r in reals)) - reals
            if more:
                reals |= more
                grown = True
    return table


def ambiguous_aliases(tree):
    """Names that may stand for two different things: imported from two places in this file
    (`try: from a import f as g` / `except: from b import h as g`), or aliased to two in the project."""
    sources = {}
    for n in ast.walk(tree):
        if isinstance(n, (ast.Import, ast.ImportFrom)):
            for a in n.names:
                sources.setdefault(a.asname or a.name.split(".")[0], set()).add((getattr(n, "module", None), a.name))
    return {name for name, found in sources.items() if len(found) > 1} | {
        name for name, reals in ALIASES.items() if len({r for r in reals if r not in ALIASES}) > 1
    }


def has_init(cls):
    return any(isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)) and n.name == "__init__" for n in cls.body)


def class_table(trees):
    """(name, base names, has its own `__init__`) of every class of the parsed files, aliases resolved."""
    table = []
    for tree in trees:
        for c in ast.walk(tree):
            if isinstance(c, ast.ClassDef):
                bases = [base_name(b) for b in c.bases]
                table.append((c.name, [x for b in bases for x in {b} | ALIASES.get(b, set())], has_init(c)))
    return table


def project_trees(project):
    trees = []
    for resource in project.get_python_files():
        try:
            trees.append(ast.parse(resource.read()))
        except (SyntaxError, ValueError, RopeError):
            pass
    return trees


class Family:
    """The class being changed and everything that derives from it, anywhere in the project, by name.
    `ctor`: those whose constructor is the class's own `__init__`. `related`: also the bases, which
    may stand for it."""

    def __init__(self, table, root, ancestors=()):
        self.root = root
        self.all = self.grow(table, root, False)
        self.ctor = self.grow(table, root, True)
        self.related = self.all | set(ancestors)

    @staticmethod
    def grow(table, root, inherit_only):
        names, grown = ({root} if root else set()), True
        while grown:
            grown = False
            for name, bases, init in table:
                if name not in names and not (inherit_only and init) and any(b in names for b in bases):
                    names.add(name)
                    grown = True
        return names


def candidate_calls(tree, names, init, fam):
    """Calls that may be calls of the function: named like it or like an import alias of it. For a
    constructor change: the class and the subclasses that inherit its `__init__`, `cls(...)`,
    `self.__class__(...)` and `type(self)(...)` inside the family, `Base.__init__(...)`, and
    `super().__init__(...)` in the subclasses."""
    out, parents = [], parent_map(tree)
    for node in ast.walk(tree):
        if not isinstance(node, ast.Call):
            continue
        func = node.func
        callee = callee_name(func)
        reals = {callee} | ALIASES.get(callee, set())
        if init:
            holder = enclosing(node, parents, ast.ClassDef)
            inside = holder is not None and holder.name in fam.all
            hit = isinstance(func, (ast.Name, ast.Attribute)) and bool(reals & fam.ctor)
            hit = hit or (isinstance(func, ast.Name) and func.id == "cls" and inside)
            hit = hit or (isinstance(func, ast.Attribute) and func.attr == "__class__" and inside)
            hit = hit or (isinstance(func, ast.Call) and callee_name(func.func) == "type" and inside)
            if isinstance(func, ast.Attribute) and func.attr == "__init__":
                owner = func.value
                hit = hit or (is_super_call(owner) and inside and holder.name != fam.root)
                hit = hit or bool(({callee_name(owner)} | ALIASES.get(callee_name(owner), set())) & fam.ctor)
        else:
            hit = bool(reals & names)
        if hit:
            out.append(node)
    return sorted(out, key=lambda n: (n.func.end_lineno, n.func.end_col_offset))


def is_super_call(node):
    return isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id == "super"


def enclosing(node, parents, kinds):
    while node is not None:
        node = parents.get(id(node))
        if isinstance(node, kinds):
            return node
    return None


def bindings(scope, name):
    """How often `name` is bound in `scope`, nested scopes included (a nested one may shadow it)."""
    n = 0
    for sub in ast.walk(scope):
        if isinstance(sub, ast.arg):
            n += sub.arg == name
        elif isinstance(sub, ast.Name):
            n += sub.id == name and not isinstance(sub.ctx, ast.Load)
        elif isinstance(sub, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            n += sub is not scope and sub.name == name
        elif isinstance(sub, ast.ExceptHandler) or type(sub).__name__ in ("MatchAs", "MatchStar"):
            n += getattr(sub, "name", None) == name
        elif isinstance(sub, (ast.Import, ast.ImportFrom)):
            n += sum((a.asname or a.name.split(".")[0]) == name for a in sub.names)
        elif isinstance(sub, (ast.Global, ast.Nonlocal)):
            n += 2 * (name in sub.names)
    return n


def receiver_annotation(name, node, parents):
    """The annotation of the parameter or variable `name` of the function holding `node`, only when
    that is the one place the name is bound (anywhere in the function, nested scopes included)."""
    scope = enclosing(node, parents, (ast.FunctionDef, ast.AsyncFunctionDef))
    if scope is None or bindings(scope, name) != 1:
        return None
    a = scope.args
    for arg in a.posonlyargs + a.args + a.kwonlyargs + [x for x in (a.vararg, a.kwarg) if x]:
        if arg.arg == name:
            return arg.annotation
    for sub in ast.walk(scope):
        if isinstance(sub, ast.AnnAssign) and isinstance(sub.target, ast.Name) and sub.target.id == name:
            return sub.annotation
    return None


ABSTRACT = {"Protocol", "ABC", "ABCMeta"}


def is_abstract_def(cls):
    """A class that may stand for any subclass: a Protocol or an ABC."""
    names = [base_name(b) for b in cls.bases] + [callee_name(k.value) for k in cls.keywords if k.arg == "metaclass"]
    return any(n in ABSTRACT for n in names)


NESTED = (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda, ast.ClassDef, ast.ListComp, ast.SetComp, ast.DictComp, ast.GeneratorExp)
COMPREHENSIONS = NESTED[4:]


def fn_params(node):
    a = node.args
    return a.posonlyargs + a.args + a.kwonlyargs + [x for x in (a.vararg, a.kwarg) if x]


def outer_parts(node):
    """What a nested scope evaluates in the scope around it."""
    if isinstance(node, ast.ClassDef):
        return node.decorator_list + node.bases + [k.value for k in node.keywords]
    if isinstance(node, ast.Lambda) or isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
        a = node.args
        notes = [x.annotation for x in fn_params(node) if x.annotation] + ([node.returns] if getattr(node, "returns", None) else [])
        return list(getattr(node, "decorator_list", [])) + a.defaults + [x for x in a.kw_defaults if x] + notes
    return [node.generators[0].iter]


def own_nodes(scope):
    """The nodes of one scope: a nested scope only as a node, with what it evaluates around it."""
    if isinstance(scope, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
        stack = list(scope.body)
    elif isinstance(scope, ast.Lambda):
        stack = [scope.body]
    else:
        stack = [scope.elt] if hasattr(scope, "elt") else [scope.key, scope.value]
        for i, g in enumerate(scope.generators):
            stack += [g.target, *g.ifs] + ([g.iter] if i else [])
    while stack:
        n = stack.pop()
        yield n
        stack.extend(outer_parts(n) if isinstance(n, NESTED) else ast.iter_child_nodes(n))


def binds_name(n, name):
    """Whether a node binds `name` other than through a plain name (those are `Name` nodes)."""
    if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
        return n.name == name
    if isinstance(n, (ast.Import, ast.ImportFrom)):
        return any((a.asname or a.name.split(".")[0]) == name for a in n.names)
    return name in (getattr(n, "name", None), getattr(n, "rest", None)) and not isinstance(n, ast.alias)


def scope_binds(scope, name):
    """Whether `name` is a local of the scope (and not declared global or nonlocal in it)."""
    comp = isinstance(scope, COMPREHENSIONS)
    local = not comp and isinstance(scope, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)) and any(x.arg == name for x in fn_params(scope))
    for n in own_nodes(scope):
        if isinstance(n, (ast.Global, ast.Nonlocal)) and name in n.names:
            return False
        if isinstance(n, ast.Name):
            local = local or n.id == name and isinstance(n.ctx, (ast.Store, ast.Del)) and not (comp and isinstance(n.ctx, ast.Store) and WALRUS.get(id(n)))
        elif isinstance(n, COMPREHENSIONS) and not comp:  # `:=` in a comprehension binds in the scope around it
            local = local or any(isinstance(w, ast.NamedExpr) and w.target.id == name for w in ast.walk(n))
        else:
            local = local or binds_name(n, name)
    return local


WALRUS = {}  # id of a `:=` target -> True


def fstring_clashes(tree):
    """Nodes of an f-string that share kind and position with another of the same f-string. Before
    Python 3.12 the position of an expression inside an f-string is that of its first equal text."""
    seen, clash = {}, {}
    for js in ast.walk(tree):
        if isinstance(js, ast.JoinedStr):
            for n in ast.walk(js):
                if hasattr(n, "end_col_offset") and not isinstance(n, (ast.JoinedStr, ast.FormattedValue, ast.Constant)):
                    key = (type(n), n.lineno, n.col_offset, n.end_lineno, n.end_col_offset)
                    if seen.setdefault(key, n) is not n:
                        clash[key] = n
    return clash


def node_key(n):
    return (type(n), n.lineno, n.col_offset, n.end_lineno, n.end_col_offset)


def param_uses(src, fn, old, clash, where):
    """Spans of the parameter `old` in the body of `fn`, with the scoping Python gives it: a nested
    function, lambda, comprehension or class that has its own `old` is left alone. rope does not
    know every kind of parameter as a name, so the parameters are renamed here."""
    spans = []
    WALRUS.clear()
    for n in ast.walk(fn):
        if isinstance(n, ast.NamedExpr):
            WALRUS[id(n.target)] = True

    def refuse(why, node):
        raise Refused(f"{where}:{node.lineno}: {why}; edit it by hand")

    def resolves(chain):
        for i in range(len(chain) - 1, 0, -1):
            if any(isinstance(x, ast.Global) and old in x.names for x in own_nodes(chain[i])):
                return False
            if (i == len(chain) - 1 or not isinstance(chain[i], ast.ClassDef)) and scope_binds(chain[i], old):
                return False
        return True

    def visit(scope, chain):
        for n in own_nodes(scope):
            if len(chain) == 1 and binds_name(n, old):
                refuse(f"'{old}' is bound in the body in a way that cannot be renamed here", n)
            if isinstance(n, NESTED):
                visit(n, chain + [n])
            elif isinstance(n, ast.Nonlocal) and old in n.names:
                refuse(f"'{old}' is declared nonlocal", n)
            elif isinstance(n, ast.Name) and n.id == old and resolves(chain):
                start, end = src.span(n)
                if src.text[start:end] != old or node_key(n) in clash:
                    refuse(f"'{old}' appears in an f-string that Python before 3.12 cannot locate", n)
                spans.append((start, end))

    visit(fn, [fn])
    return spans


def key_of(obj):
    try:
        return (obj.get_module().get_resource().real_path, obj.get_ast().lineno)
    except Exception:
        return None


def class_attribute(cls, name, seen=None):
    """The object `name` of a rope class, looked up through its bases."""
    seen = seen or set()
    if id(cls) in seen:
        return None
    seen.add(id(cls))
    found = cls.get_attributes().get(name)
    if found is not None:
        return found.get_object()
    for base in cls.get_superclasses():
        found = class_attribute(base, name, seen)
        if found is not None:
            return found
    return None


def as_class(project, module, src, expr):
    py = evaluate.eval_location(module, src.span(expr)[1] - 1)
    obj = py.get_object() if py is not None else None
    return obj if isinstance(obj, pyobjects.PyClass) else None


def lineage(cls, seen=None):
    seen = [] if seen is None else seen
    if not any(c is cls for c in seen):
        seen.append(cls)
        for base in cls.get_superclasses():
            lineage(base, seen)
    return seen


def unrelated(cls, related):
    """Proof that a receiver of rope class `cls` is not the family: every class it derives from is
    resolved, and none is related to the family or a Protocol/ABC. Builtin bases prove it."""
    for c in lineage(cls):
        try:
            node = c.get_ast()
        except AttributeError:
            continue
        if node.name in related or is_abstract_def(node) or len(c.get_superclasses()) != len(node.bases):
            return False
    return True


def reaches(project, resource, src, node, root, seen):
    """Whether the class `node` derives from the class with key `root`: True when any base does,
    None when none does but a base does not resolve or its name is bound more than once (rope
    keeps only the last binding), False when every base resolves to something else."""
    module = project.get_pymodule(resource)
    tree = ast.parse(src.text)
    unsure = False
    for base in node.bases:
        base = base.value if isinstance(base, ast.Subscript) else base
        head = base
        while isinstance(head, ast.Attribute):
            head = head.value
        try:
            py = evaluate.eval_location(module, src.span(base)[1] - 1)
            obj = py.get_object() if py is not None else None
        except Exception:
            obj = None
        if isinstance(obj, pyobjects.PyClass):
            key = key_of(obj)
            if key == root:
                return True
            if key not in seen:
                seen.add(key)
                where = obj.get_module().get_resource()
                found = reaches(project, where, Src(where.read()), obj.get_ast(), root, seen)
                if found:
                    return True
                unsure = unsure or found is None
        elif not isinstance(obj, builtins.BuiltinClass):
            unsure = True
        unsure = unsure or isinstance(head, ast.Name) and bindings(tree, head.id) > 1
    return None if unsure else False


def other_function(project, module, src, parents, node, changing, related):
    """Whether rope can tie the call to a function or class that is not being changed, through a
    receiver that cannot be the family."""
    kinds = tuple(getattr(pyobjects, n) for n in ("PyFunction", "PyClass", "AbstractFunction", "AbstractClass") if hasattr(pyobjects, n))
    func = node.func
    try:
        py = evaluate.eval_location(module, src.span(func)[1] - 1)
        obj = py.get_object() if py is not None else None
        if isinstance(obj, pyobjects.PyClass):  # a constructor call: through an inherited `__init__` too
            init = class_attribute(obj, "__init__")
            if init is None and not unrelated(obj, related):  # a base rope cannot resolve may hold it
                return False
            return key_of(init if init is not None else obj) not in changing
        if isinstance(obj, kinds):
            owner = getattr(obj, "parent", None)
            return key_of(obj) not in changing and not (isinstance(owner, pyobjects.PyClass) and not unrelated(owner, related))
        if not isinstance(func, ast.Attribute):
            return False
        receiver, found = func.value, None
        if is_super_call(receiver):
            cls = enclosing(node, parents, ast.ClassDef)
            for base in cls.bases if cls else []:
                owner = as_class(project, module, src, base.value if isinstance(base, ast.Subscript) else base)
                found = owner and class_attribute(owner, func.attr)
                if found is not None:
                    break
        elif isinstance(receiver, ast.Name):
            annotation = receiver_annotation(receiver.id, node, parents)
            owner = as_class(project, module, src, annotation) if isinstance(annotation, (ast.Name, ast.Attribute)) else None
            if owner is None or not unrelated(owner, related):
                return False
            found = class_attribute(owner, func.attr)
        return isinstance(found, kinds) and key_of(found) not in changing
    except Exception:
        return False


def calls_changing(project, resource, src, node, changing):
    """Whether rope resolves the call to one of the functions being changed."""
    try:
        py = evaluate.eval_location(project.get_pymodule(resource), src.span(node.func)[1] - 1)
        obj = py.get_object() if py is not None else None
        return isinstance(obj, pyobjects.PyFunction) and key_of(obj) in changing
    except Exception:
        return False


def unresolved_calls(project, resource, src, tree, found, names, init, changing, fam, ambiguous=()):
    """(in the family, line of the callee's name, source line) of the calls nobody resolved and rope
    can't tie to another function."""
    out, module, parents = [], None, parent_map(tree)
    for node in candidate_calls(tree, names, init, fam):
        if src.span(node.func)[1] in found:
            continue
        try:
            module = module or project.get_pymodule(resource)
        except Exception:
            module = None
        if module is None or callee_name(node.func) in ambiguous or not other_function(project, module, src, parents, node, changing, fam.related):
            holder = enclosing(node, parents, ast.ClassDef)
            line = node.func.end_lineno
            out.append((holder is not None and holder.name in fam.all, line, src.lines[line - 1].strip()))
    return out


def class_keys(project, targets):
    """(path, line) of the classes that hold the functions being changed."""
    keys = set()
    for file, line in targets:
        try:
            for node in ast.walk(ast.parse(to_resource(project, file).read())):
                if isinstance(node, ast.ClassDef) and any(getattr(n, "lineno", 0) == line for n in node.body):
                    keys.add((file, node.lineno))
        except (SyntaxError, RopeError):
            pass
    return keys


def open_project(root):
    return Project(root, ropefolder=None, ignored_resources=IGNORED)


def to_resource(project, path):
    return libutils.path_to_resource(project, path)


PROPERTY = ("property", "setter", "getter", "deleter", "cached_property")


def check_not_property(d):
    if any(n.split(".")[-1] in PROPERTY for n in d.decorators()):
        raise Refused("Cannot change the signature of a property")


def function_at(project, path, caret):
    """The ChangeSignature of the function at `caret`, or of the `def` header the caret is in."""
    res = to_resource(project, path)
    try:
        return ChangeSignature(project, res, caret)
    except RopeError as first:
        text = res.read()
        src = Src(text)
        try:
            tree = ast.parse(text)
        except SyntaxError as e:
            raise Refused(f"Syntax error: {e.msg} (line {e.lineno})")
        line = src.line_of(caret)
        best = None
        for node in ast.walk(tree):
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                header_end = node.body[0].lineno - 1 if node.body[0].lineno > node.lineno else node.lineno
                if node.lineno <= line <= max(header_end, node.lineno):
                    best = node
        if best is None:
            raise Refused("Caret should be on a function, a method or a call of one")
        found = Def(best, src)
        check_not_property(found)
        try:
            return ChangeSignature(project, res, found.name_offset)
        except RopeError as e:
            if isinstance(best, ast.AsyncFunctionDef):
                raise Refused(f"rope before 1.16 does not recognise an `async def` method: {e}")
            raise


def defs_by_name_offset(src):
    tree = ast.parse(src.text)
    out = {}
    for node in ast.walk(tree):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            d = Def(node, src)
            out[d.name_offset] = (d, node)
    return out, tree


def locate(cs):
    """(path, Def, in_class) of the function the ChangeSignature is about."""
    func = cs.pyname.get_object()
    res = func.get_module().get_resource()
    src = Src(res.read())
    src.path = res.real_path
    lineno = func.get_ast().lineno
    tree = ast.parse(src.text)
    in_class = isinstance(func.parent, pyobjects.PyClass)
    for node in ast.walk(tree):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.lineno == lineno:
            return res, Def(node, src), in_class
    raise Refused("The function is defined outside a Python source file")


def at_caret(d, caret, req_file):
    """The definition whose header holds the caret, when the scope defines the name more than once
    (rope answers with the last one)."""
    if d.src.text and os.path.realpath(req_file) == os.path.realpath(d.src.path):
        line = d.src.line_of(caret)
        for node in ast.walk(ast.parse(d.src.text)):
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name == d.node.name and node.lineno != d.node.lineno:
                header_end = node.body[0].lineno - 1 if node.body[0].lineno > node.lineno else node.lineno
                if node.lineno <= line <= header_end:
                    return Def(node, d.src)
    return d


def check_collision(res, d, new_name):
    """Refuses a function name that another definition or variable of the same scope has."""
    for parent in ast.walk(ast.parse(d.src.text)):
        body = getattr(parent, "body", None)
        if not isinstance(body, list):
            continue
        mine = [n for n in body if getattr(n, "lineno", 0) == d.node.lineno and getattr(n, "name", None) == d.node.name]
        if not mine:
            continue
        for node in body:
            if node is mine[0]:
                continue
            names = []
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
                names = [node.name]
            elif isinstance(node, (ast.Assign, ast.AnnAssign)):
                targets = node.targets if isinstance(node, ast.Assign) else [node.target]
                names = [t.id for t in targets if isinstance(t, ast.Name)]
            if new_name in names:
                raise Refused(f"'{new_name}' is already defined in the same scope")


def info(req):
    project = open_project(req["root"])
    try:
        cs = function_at(project, req["file"], caret_offset(project, req))
        res, d, in_class = locate(cs)
        d = at_caret(d, caret_offset(project, req), req["file"])
        kind = d.kind(in_class)
        decorators = d.decorators()
        check_not_property(d)
        return {
            "name": d.node.name,
            "kind": kind,
            "isInit": d.node.name == "__init__",
            "params": [r.as_json() for r in d.rows],
            "returnType": d.src.text[slice(*d.src.span(d.node.returns))] if d.node.returns else "",
            "decorators": decorators,
            "implicit": 0 if kind in ("function", "static") else 1,
            "file": res.real_path,
            "line": d.src.line_of(d.name_offset) - 1,
            "col": len(d.src.text[d.src.starts[d.src.line_of(d.name_offset) - 1] : d.name_offset].encode("utf-16-le")) // 2,
        }
    finally:
        project.close()


def caret_offset(project, req):
    text = to_resource(project, req["file"]).read()
    return Src(text).pos(req["line"], req["col"])


BEFORE = {}  # path -> text before this request changed it


def apply_changes(changes):
    for c in changes.changes:
        if isinstance(c, ChangeContents):
            BEFORE.setdefault(c.resource.real_path, c.resource.read())
            OVERLAY[c.resource.real_path] = c.new_contents


def change(req):
    spec = req["change"]
    rows = spec["params"]
    project = open_project(req["root"])
    warnings = []
    unresolved = []
    try:
        cs = function_at(project, req["file"], caret_offset(project, req))
        res, d, in_class = locate(cs)
        d = at_caret(d, caret_offset(project, req), req["file"])
        kind = d.kind(in_class)
        check_not_property(d)
        old_name = d.node.name
        new_name = spec["name"].strip()
        if new_name != old_name and (old_name == "__init__" or not new_name.isidentifier() or keyword.iskeyword(new_name)):
            raise Refused("Cannot rename the function to '%s'" % new_name)
        kinds = validate(rows, d, kind)
        if new_name != old_name:
            check_collision(res, d, new_name)
        hierarchy = bool(spec.get("hierarchy")) and in_class and old_name != "__init__"  # constructors are not virtual
        kept = {r["originalIndex"] for r in rows}
        used = {n.id for stmt in d.node.body for n in ast.walk(stmt) if isinstance(n, ast.Name)}
        for row in d.rows:
            if row.kind != "marker" and row.index not in kept and row.base() in used:
                warnings.append(f"Parameter '{row.base()}' is removed but still used in the body of '{old_name}'.")
        path, def_line, def_name_off = res.real_path, d.node.lineno, d.name_offset
        for n in d.decorators():
            if n.split(".")[-1] not in TRANSPARENT:
                warnings.append(f"'{old_name}' is decorated with @{n}: calls through the decorator may not match the new signature.")
        renamed = [
            (r["originalIndex"], r["name"].lstrip("*"))
            for r in rows
            if r["originalIndex"] >= 0 and r["name"] not in ("/", "*")
            and r["name"].lstrip("*") != d.rows[r["originalIndex"]].base()
        ]
        olds = {r.base() for r in d.rows if r.kind != "marker"}
        in_body = used | {a.arg for stmt in d.node.body for a in ast.walk(stmt) if isinstance(a, ast.arg)}
        for stmt in d.node.body:
            for n in ast.walk(stmt):
                if isinstance(n, (ast.Import, ast.ImportFrom)):
                    in_body |= {a.asname or a.name.split(".")[0] for a in n.names}
                elif isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.ExceptHandler)) and n.name:
                    in_body.add(n.name)
        for i, name in renamed:
            if name in olds - {d.rows[i].base()}:
                raise Refused(f"Cannot rename '{d.rows[i].base()}' to '{name}': another parameter has that name")
            if name in in_body:
                warnings.append(f"'{name}' is already used in the body of '{old_name}': the renamed parameter '{d.rows[i].base()}' will share it.")

        ctor = cs.others[0] if cs.others else None
        names = {old_name, ctor} - {None}
        cls = cs.pyname.get_object().parent if in_class else None
        ancestors = {c.get_ast().name for c in lineage(cls) if hasattr(c, "get_ast")} if cls is not None else ()
        trees = project_trees(project)
        ALIASES.clear()
        ASSIGNED.clear()
        ALIASES.update(alias_table(trees))
        fam = Family(class_table(trees), cls.get_ast().name if cls is not None else None, ancestors)
        if cls is not None and old_name != "__init__":
            for base in lineage(cls)[1:]:
                if hasattr(base, "get_ast") and old_name in base.get_attributes():
                    warnings.append(f"'{old_name}' overrides {base.get_ast().name}.{old_name}: the base method and the calls through it were not changed.")
                    break
        clashes = {}
        for resource in project.get_python_files():
            text = resource.read()
            if FSTRING.search(text):
                try:
                    tree = ast.parse(text)
                except SyntaxError:
                    continue
                clashes[resource.real_path] = fstring_clashes(tree)
                if new_name != old_name and old_name in text:
                    sc = Src(text)
                    for node in clashes[resource.real_path].values():
                        if old_name in sc.text[slice(*sc.span(node))]:
                            raise Refused(f"{rel(req, resource.real_path)}:{node.lineno}: '{old_name}' appears twice in an f-string that Python before 3.12 cannot locate; edit it by hand")
        site_calls, site_values = read_sites(project, req, names, ctor, fam)
        root_key = key_of(cls) if cls is not None else None
        targets = [(path, def_line)]  # the function and the overrides of the family that take the same parameters
        renames = [(path, def_line)]  # all its overrides follow a new name
        if hierarchy:
            for resource in project.get_python_files():
                text = resource.read()
                if old_name not in text:
                    continue
                try:
                    tree, (file_defs, _) = ast.parse(text), defs_by_name_offset(Src(text))
                except SyntaxError:
                    continue
                src = Src(text)
                for c in ast.walk(tree):
                    if not (isinstance(c, ast.ClassDef) and c.name in fam.all):
                        continue
                    found = reaches(project, resource, src, c, root_key, set())
                    if found is None:
                        warnings.append(f"{rel(req, resource.real_path)}:{c.lineno}: a base of '{c.name}' could not be resolved, so its '{old_name}' was not updated.")
                    if not found:
                        continue
                    for stmt in c.body:
                        entry = next((v[0] for v in file_defs.values() if v[0].node.lineno == stmt.lineno), None)
                        if entry is None or entry.node.name != old_name:
                            continue
                        key = (resource.real_path, stmt.lineno)
                        renames.append(key)
                        if shape(entry) == shape(d):
                            targets.append(key)
                        else:
                            warnings.append(f"{rel(req, key[0])}:{key[1]}: the override has a different parameter list and was not updated.")
        tree0 = ast.parse(d.src.text)
        parents0 = parent_map(tree0)
        kinds0 = (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.Module)
        mine = next(n for n in ast.walk(tree0) if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)) and n.lineno == d.node.lineno)
        siblings = []  # other definitions of the name in the same scope: `if`/`else`, `try`/`except`, `@overload`
        for n in ast.walk(tree0):
            if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)) and n.name == old_name and n is not mine and enclosing(n, parents0, kinds0) is enclosing(mine, parents0, kinds0):
                key = (path, n.lineno)
                siblings.append(key)
                if shape(Def(n, d.src)) == shape(d):
                    targets.append(key)
                else:
                    warnings.append(f"{rel(req, path)}:{n.lineno}: another definition of '{old_name}' has a different parameter list and was not updated.")
        changing = set(targets) | set(siblings) | class_keys(project, targets)
        project.close()

        def find_def(project, file, line):
            r = to_resource(project, file)
            defs, _ = defs_by_name_offset(Src(r.read()))
            return r, next(v for v in defs.values() if v[0].node.lineno == line)[0]

        for file, line in renames if new_name != old_name else []:
            project = open_project(req["root"])
            try:
                r, target = find_def(project, file, line)
                apply_changes(Rename(project, r, target.name_offset).get_changes(new_name, in_hierarchy=False, docs=True))
            finally:
                project.close()

        project = open_project(req["root"])
        try:
            r = to_resource(project, path)
            src = Src(r.read())
            defs, _ = defs_by_name_offset(src)
            target = next(v for v in defs.values() if v[0].node.lineno == def_line)[0]
            cs = ChangeSignature(project, r, target.name_offset)
            edits = {}  # path -> [(start, end, text)]

            def add(p, start, end, text):
                edits.setdefault(p, []).append((start, end, text))

            finders = []
            for file, line in targets:
                other, found_def = find_def(project, file, line)
                own_cs = cs if (file, line) == (path, def_line) else ChangeSignature(project, other, found_def.name_offset)
                finders.append((occurrences.create_finder(project, own_cs.name, own_cs.pyname, instance=own_cs.primary), False))
            if cs.others:
                finders.append((occurrences.create_finder(project, cs.others[0], cs.others[1], only_calls=True), True))
            implicit_default = 0 if kind in ("function", "static") else 1
            own_found = False
            es, ee, et = definition_edit(target, rows)
            own_needed = et != target.src.text[es:ee]
            # appending parameters leaves a call through a stored reference valid; anything else may not
            reshaped = [(r["originalIndex"], k) for r, k in zip(rows, kinds)][: len(target.rows)] != [
                (r.index, r.kind) for r in target.rows
            ] or any(not d.rows[i].name.startswith("*") for i, _ in renamed)
            taken = {r["name"].lstrip("*") for r in rows if r["originalIndex"] < 0} | {n for _, n in renamed}

            def used_as_value(file, line, label=new_name):
                if reshaped:
                    message = f"{rel(req, file)}:{line}: '{label}' is used as a value; calls through it were not updated."
                    if message not in warnings:
                        warnings.append(message)

            for file, line in site_values:
                used_as_value(file, line)
            words = {cs.name, ctor or cs.name, old_name, new_name, *fam.all}
            words |= {alias for alias, reals in ALIASES.items() if reals & words}
            for resource in project.get_python_files():
                text = resource.read()
                if not any(w in text for w in words) and resource.real_path not in site_calls:
                    continue
                s = Src(text)
                try:
                    tree = ast.parse(text)
                except SyntaxError:
                    warnings.append(f"{rel(req, resource.real_path)}: has a syntax error; its calls were not checked.")
                    continue
                every = calls_of(tree)
                calls = {s.span(node.func)[1]: node for node in every}
                uses = value_uses(s, tree)
                file_defs, _ = defs_by_name_offset(s)
                found_calls = {}  # end of the callee -> (node, is_ctor, receiver_is_class)
                definitions = []

                clash = clashes.get(resource.real_path, {})
                for file, line in targets:
                    if file != resource.real_path:
                        continue
                    od = next(v[0] for v in file_defs.values() if v[0].node.lineno == line)
                    own = file == path and line == target.node.lineno
                    own_found = own_found or own
                    for i, name in renamed:
                        for a, b in param_uses(s, od.node, d.rows[i].base(), clash, rel(req, file)):
                            add(file, a, b, name)
                    es, ee, et = definition_edit(od, rows if own else override_rows(rows, target, od))
                    if et != s.text[es:ee]:
                        definitions.append((es, ee, et))
                for file, line in siblings:
                    if file == resource.real_path and new_name != old_name:
                        od = next(v[0] for v in file_defs.values() if v[0].node.lineno == line)
                        at = od.name_offset
                        if s.text[at : at + len(old_name)] == old_name:
                            add(file, at, at + len(old_name), new_name)

                for f, is_ctor in finders:
                    for occ in f.find_occurrences(resource):
                        start, end = occ.get_word_range()
                        if occ.is_defined():
                            continue
                        if occ.is_called():
                            node = calls.get(end)
                            if node is None:
                                continue
                            primary, _ = occ.get_primary_and_pyname()
                            is_class = primary is not None and isinstance(primary.get_object(), pyobjects.PyClass)
                            found_calls.setdefault(end, (node, is_ctor, is_class))
                        elif not is_ctor and end in uses:
                            used_as_value(resource.real_path, s.line_of(start))
                if old_name == "__init__":
                    for line, name in class_value_uses(tree, fam.ctor | {a for a, reals in ALIASES.items() if reals & fam.ctor}):
                        used_as_value(resource.real_path, line, name)
                for index, is_ctor in site_calls.get(resource.real_path, {}).items():
                    node = every[index]
                    end = s.span(node.func)[1]
                    is_class = False
                    if isinstance(node.func, ast.Attribute):
                        try:
                            py = evaluate.eval_location(project.get_pymodule(resource), s.span(node.func.value)[1] - 1)
                            is_class = py is not None and isinstance(py.get_object(), pyobjects.PyClass)
                        except RopeError:
                            pass
                    found_calls.setdefault(end, (node, is_ctor, is_class))
                    # rope renames only the calls it resolves
                    callee = getattr(node.func, "attr", getattr(node.func, "id", None))
                    if new_name != old_name and callee == old_name and not is_ctor:
                        add(resource.real_path, end - len(old_name), end, new_name)

                ambiguous = ambiguous_aliases(tree)
                if old_name != "__init__" and kind in ("function", "static"):  # rope's finder matches words, not the name an alias gives a function
                    for node in candidate_calls(tree, {old_name, new_name}, False, fam):
                        end, callee = s.span(node.func)[1], callee_name(node.func)
                        if end not in found_calls and callee in ALIASES and callee not in ambiguous and calls_changing(project, resource, s, node, changing):
                            found_calls[end] = (node, False, False)

                for inside, line, text_ in unresolved_calls(
                    project, resource, s, tree, found_calls, {old_name, new_name}, old_name == "__init__", changing, fam, ambiguous
                ):
                    message = f"{rel(req, resource.real_path)}:{line}: {text_}"
                    if all(message != m for _, m in unresolved):
                        unresolved.append((inside, message))

                def render(lo, hi):
                    return splice(s.text, lo, hi, edits.get(resource.real_path, []))

                def rewrite(node, is_ctor, receiver_is_class):
                    where = f"{rel(req, resource.real_path)}:{node.lineno}"
                    try:
                        if node_key(node) in clash or not s.text[: s.span(node.func)[1]].endswith(callee_name(node.func) or "\0"):
                            raise Skip("sits in an f-string that Python before 3.12 cannot locate")
                        implicit = implicit_default
                        through_class = receiver_is_class or passes_class(node.func)
                        if kind == "method" and not is_ctor and (isinstance(node.func, ast.Name) or through_class):
                            implicit = 0
                        parts = call_parts(s, node)
                        bound, extras, kwextra, old_items = read_call(node, s, parts, render, implicit, target)
                        check_kinds(rows, kinds, target.rows, bound, extras, kwextra)
                        passed = [a.keyword for a in kwextra if a.keyword in taken]
                        if passed:
                            raise Skip(f"passes '{passed[0]}' as an extra keyword, which would now bind the parameter of that name")
                        items = emit_call(rows, kinds, implicit, bound, extras, kwextra)
                        if items == old_items:
                            return
                        lo, hi, positional, keywords = parts
                        spans = positional + [whole for whole, _ in keywords]
                        start, end = lo, hi
                        if items and spans:
                            start, end = min(x[0] for x in spans), max(x[1] for x in spans)
                        if "#" in s.text[start:end]:
                            raise Skip("has comments between its arguments")
                        for kind_, values in (("vararg", extras), ("kwarg", kwextra)):
                            if values and kind_ not in kinds:
                                warnings.append(f"{where}: the values passed to the removed '{'*' if kind_ == 'vararg' else '**'}' parameter are dropped from the call.")
                        add(resource.real_path, start, end, join_items(s, start, end, items))
                    except Skip as why:
                        warnings.append(f"{where}: the call {why} and was not updated.")

                # innermost first, so an outer call carries the rewritten inner ones
                for node, is_ctor, is_class in sorted(
                    found_calls.values(), key=lambda c: s.span(c[0])[1] - s.span(c[0])[0]
                ):
                    rewrite(node, is_ctor, is_class)
                for es, ee, et in definitions:
                    if any(es <= a and b <= ee for a, b, _ in edits.get(resource.real_path, [])):
                        raise Refused("A default value calls the function itself; edit it by hand")
                    add(resource.real_path, es, ee, et)
            if own_needed and not own_found:
                raise Refused(f"Cannot find the definition of '{old_name}' to update (rope before 1.16 does not recognise `async def`)")
            files = {}
            for p, found in edits.items():
                text = to_resource(project, p).read()
                BEFORE.setdefault(p, text)
                files[p] = splice(text, 0, len(text), set(found))
            for p, text in OVERLAY.items():  # files only the renames touched
                files.setdefault(p, text)
            before = {}
            for p in list(files):
                old = BEFORE.get(p)
                if old is None:
                    old = req["original"][p] if p in req["original"] else to_resource(project, p).read()
                if files[p] == old:
                    del files[p]
                    continue
                try:
                    compile(files[p], p, "exec", dont_inherit=True)
                except (SyntaxError, ValueError) as e:
                    try:
                        compile(old, p, "exec", dont_inherit=True)
                    except (SyntaxError, ValueError):
                        pass  # it did not compile before either
                    else:
                        raise Refused(f"The new signature would make {rel(req, p)} invalid: {getattr(e, 'msg', e)} (line {getattr(e, 'lineno', '?')})")
                before[p] = old
            return {"files": files, "before": before, "warnings": warnings, "unresolved": [m for _, m in sorted(unresolved, key=lambda u: not u[0])][:UNRESOLVED_CAP], "unresolved_total": len(unresolved)}
        finally:
            project.close()
    finally:
        project.close()


def rel(req, path):
    try:
        out = os.path.relpath(path, req["root"])
    except ValueError:
        out = path
    return (path if out.startswith("..") else out).replace(os.sep, "/")


def main():
    req = json.loads(sys.stdin.buffer.read())  # not the ANSI code page of Windows
    overlay = req.get("overlay", {})
    install_overlay(overlay)
    # what the editor shows before any change, to compare and to restore CRLF
    req["original"] = dict(overlay)
    try:
        out = {"ok": True, "result": info(req) if req["op"] == "info" else change(req)}
    except Refused as e:
        out = {"ok": False, "error": str(e)}
    except RopeError as e:
        out = {"ok": False, "error": str(e)}
    json.dump(out, sys.stdout)


if __name__ == "__main__":
    main()
