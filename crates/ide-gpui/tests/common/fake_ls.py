#!/usr/bin/env python3
"""A small stdio language server for the editor tests: full-sync documents, a fixed set of answers.

Every request is appended to $FAKE_LS_LOG as `method <json params>`, so tests can see what was asked.
Rules: an inlay hint ": i32" after the name in each `let NAME`; code lenses on each `fn NAME` line
(resolved to "N usages"); completion items `alpha` and `beta` (resolve adds documentation and an
import edit); hover answers fixed text, or a rust signature and docs on a `fn NAME` line; definition answers the first line.
"""
import json
import os
import pathlib
import re
import sys
import time

docs = {}
asked = {}
published = set()
held_ontype = {}
log = open(os.environ["FAKE_LS_LOG"], "a", buffering=1) if os.environ.get("FAKE_LS_LOG") else None


def read():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        line = line.strip()
        if not line:
            break
        if line.lower().startswith(b"content-length:"):
            length = int(line.split(b":")[1])
    return json.loads(sys.stdin.buffer.read(length))


def send(msg):
    body = json.dumps(msg).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()


def reply(req, result):
    send({"jsonrpc": "2.0", "id": req["id"], "result": result})


def publish(uri):
    out = []
    for n, line in enumerate(docs.get(uri, "").split("\n")):
        for m in re.finditer(r"Unresolved\w*", line):
            out.append({"range": {"start": {"line": n, "character": m.start()}, "end": {"line": n, "character": m.end()}},
                        "severity": 1, "code": "E0425", "source": "fake",
                        "message": "cannot find value `%s` in this scope" % m.group(0)})
    if os.environ.get("FAKE_LS_STALE") and not out:
        return
    if out or uri in published:
        published.add(uri)
        send({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": out}})


def lines_of(uri):
    return docs.get(uri, "").split("\n")


def apply(text, change):
    if "range" not in change:
        return change["text"]
    rows = text.split("\n")

    def at(p):
        return sum(len(r) + 1 for r in rows[: p["line"]]) + p["character"]

    return text[: at(change["range"]["start"])] + change["text"] + text[at(change["range"]["end"]):]


def inlay(uri):
    out = []
    for n, line in enumerate(lines_of(uri)):
        for m in re.finditer(r"\blet (\w+)", line):
            out.append({"position": {"line": n, "character": m.end()}, "label": ": i32", "kind": 1})
    return out


def lenses(uri):
    out = []
    for n, line in enumerate(lines_of(uri)):
        m = re.match(r"\s*fn (\w+)", line)
        if m:
            out.append({"range": {"start": {"line": n, "character": m.start(1)},
                                  "end": {"line": n, "character": m.end(1)}},
                        "data": m.group(1)})
    return out


def word_at(uri, p):
    line = lines_of(uri)[p["line"]]
    for m in re.finditer(r"\w+", line):
        if m.start() <= p["character"] <= m.end():
            return m.group(0)
    return None


def occurrences(uri, word):
    out = []
    for n, line in enumerate(lines_of(uri)):
        for m in re.finditer(r"\b" + re.escape(word) + r"\b", line):
            out.append({"start": {"line": n, "character": m.start()}, "end": {"line": n, "character": m.end()}})
    return out


def handle(req):
    method, params = req.get("method"), req.get("params") or {}
    if method is None:
        return
    if log:
        log.write(method + " " + json.dumps(params) + "\n")
    if method == "initialize":
        if log:
            open(log.name + ".pid", "w").write(str(os.getpid()))
        reply(req, {"capabilities": {
            "textDocumentSync": {"openClose": True, "change": 1, "save": True} if os.environ.get("FAKE_LS_SAVE") else 1,
            "inlayHintProvider": True,
            "colorProvider": True,
            "codeLensProvider": {"resolveProvider": True},
            "completionProvider": {"resolveProvider": True, "triggerCharacters": ["."]},
            "semanticTokensProvider": {"legend": {"tokenTypes": os.environ.get("FAKE_LS_LEGEND", "keyword").split(","), "tokenModifiers": []}, "full": True, "range": True},
            "hoverProvider": True,
            "signatureHelpProvider": {"triggerCharacters": ["(", ","]},
            "definitionProvider": True,
            "referencesProvider": True,
            # Only for a project that asks: other tests count on a server without it.
            "workspaceSymbolProvider": os.path.exists("store.fk"),
            "documentSymbolProvider": True,
            "implementationProvider": True,
            "typeHierarchyProvider": True,
            "callHierarchyProvider": True,
            "documentHighlightProvider": True,
            "codeActionProvider": True,
            "documentFormattingProvider": True,
            "documentRangeFormattingProvider": True,
            **({"documentOnTypeFormattingProvider": {"firstTriggerCharacter": ";", "moreTriggerCharacter": [] if os.environ.get("FAKE_LS_ONTYPE") == "semicolon" else ["}"]}}
               if os.environ.get("FAKE_LS_ONTYPE") else {}),
            "renameProvider": {"prepareProvider": True},
            "workspace": {"fileOperations": {"willRename": {"filters": [
                {"scheme": "file", "pattern": {"glob": "**/rename-retry.fk", "matches": "file"}}
            ]}}},
            # gopls' protocol for commands that ask before they run; the host uses it for a server named gopls.
            "experimental": {"interactiveResolveProvider": {"kinds": ["command"]},
                             "java-analyzer/classFile": "FAKE_LS_CLASS" in os.environ},
            "executeCommandProvider": {"commands": ["fake.apply", "fake.form"] + (["typescript.tsserverRequest"] if os.environ.get("FAKE_LS_TSSERVER") else [])},
        }})
    elif method == "textDocument/documentColor":
        reply(req, [{"range": r, "color": {"red": 1, "green": 0, "blue": 0, "alpha": 1}}
                    for r in occurrences(params["textDocument"]["uri"], "tw_red")])
    elif method == "workspace/willRenameFiles":
        if not log or not os.path.isfile(log.name + ".ready"):
            send({"jsonrpc": "2.0", "id": req["id"], "error": {"code": -32603, "message": "Index unavailable"}})
        else:
            main = params["files"][0]["oldUri"].rsplit("/", 1)[0] + "/main.fk"
            reply(req, {"changes": {main: [{"newText": "price", "range": {
                "start": {"line": 0, "character": 4}, "end": {"line": 0, "character": 16}}}]}})
    elif method == "java-analyzer/classFile":
        reply(req, {"uri": pathlib.Path(os.environ["FAKE_LS_CLASS"]).as_uri()})
    elif method == "java-analyzer/projectClasspath":
        reply(req, {"classPaths": [os.environ["FAKE_LS_CLASSPATH"]], "modulePaths": []})
    elif method == "textDocument/didOpen":
        d = params["textDocument"]
        docs[d["uri"]] = d["text"]
        if "FAKE_LS_CLASSPATH" in os.environ:
            send({"jsonrpc": "2.0", "method": "$/progress",
                  "params": {"token": "java-analyzer/load", "value": {"kind": "end"}}})
        publish(d["uri"])
        # `show: <file>` asks the client to show that file of the folder, its second line's word selected,
        # as sourcekit-lsp's Expand Macro does with the expansion.
        m = re.search(r"show: (\S+)", d["text"])
        if m:
            shown = d["uri"].rsplit("/", 1)[0] + "/" + m.group(1)
            send({"jsonrpc": "2.0", "id": 9002, "method": "window/showDocument", "params": {
                "uri": shown, "takeFocus": True,
                "selection": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 7}}}})
    elif method == "textDocument/didChange":
        uri = params["textDocument"]["uri"]
        for change in params["contentChanges"]:
            docs[uri] = apply(docs[uri], change)
        publish(uri)
    elif method == "textDocument/inlayHint":
        reply(req, inlay(params["textDocument"]["uri"]))
    elif method == "textDocument/semanticTokens/full" and "// too large" in "\n".join(lines_of(params["textDocument"]["uri"])[:1]):
        send({"jsonrpc": "2.0", "id": req["id"], "error": {"code": 0, "message": "range too large"}})
    elif method in ("textDocument/semanticTokens/full", "textDocument/semanticTokens/range"):
        lines = params["range"] if "range" in params else None
        data, prev = [], 0
        for n, line in enumerate(lines_of(params["textDocument"]["uri"])):
            m = re.search(r"\blet\b", line)
            if m and (not lines or lines["start"]["line"] <= n <= lines["end"]["line"]):
                data += [n - prev, m.start(), 3, 0, 0]
                prev = n
        reply(req, {"data": data})
    elif method == "textDocument/documentSymbol":
        if log and os.path.exists(log.name + ".slow_outline"):
            time.sleep(1.5)
        all_lines = lines_of(params["textDocument"]["uri"])
        fns = []
        for n, line in enumerate(all_lines):
            m = re.match(r"\s*fn (\w+)", line)
            if m:
                name = {"start": {"line": n, "character": m.start(1)}, "end": {"line": n, "character": m.end(1)}}
                fns.append((n, {"name": m.group(1), "kind": 12, "selectionRange": name,
                                "range": {"start": {"line": n, "character": 0}, "end": {"line": n, "character": len(line)}}}))
        starts = [n for n, l in enumerate(all_lines) if l.startswith("class ")]
        out = []
        for k, n in enumerate(starts):
            end = (starts[k + 1] - 1) if k + 1 < len(starts) else len(all_lines) - 1
            m = re.match(r"class (\w+)", all_lines[n])
            out.append({"name": m.group(1), "kind": 5,
                        "selectionRange": {"start": {"line": n, "character": 6}, "end": {"line": n, "character": 6 + len(m.group(1))}},
                        "range": {"start": {"line": n, "character": 0}, "end": {"line": end, "character": len(all_lines[end])}},
                        "children": [f for r, f in fns if n < r <= end]})
        out += [f for r, f in fns if not any(st <= r for st in starts)]
        reply(req, out)
    elif method in ("textDocument/formatting", "textDocument/rangeFormatting"):
        uri = params["textDocument"]["uri"]
        row = params["range"]["start"]["line"] if "range" in params else 0
        line = lines_of(uri)[row]
        reply(req, [] if line.startswith("LET") else [
            {"range": {"start": {"line": row, "character": 0}, "end": {"line": row, "character": 3}}, "newText": "LET"}])
    elif method == "textDocument/onTypeFormatting":
        # The typed character gets a "!" behind it. With a `.slow_ontype` file next to the log the answer is held
        # until the client cancels the request, then sent late.
        if log:
            log.write("ontype-id %s\n" % json.dumps(req["id"]))
        p = params["position"]
        edits = [{"range": {"start": {"line": p["line"], "character": p["character"] - 1},
                            "end": {"line": p["line"], "character": p["character"]}},
                  "newText": params["ch"] + "!"}]
        if log and os.path.exists(log.name + ".slow_ontype"):
            held_ontype[req["id"]] = (req, edits)
        else:
            reply(req, edits)
    elif method == "$/cancelRequest":
        held = held_ontype.pop(params["id"], None)
        if held:
            reply(held[0], held[1])
    elif method == "textDocument/codeAction":
        uri = params["textDocument"]["uri"]
        bad = [d for d in params.get("context", {}).get("diagnostics", []) if d.get("code") == "E0425"]
        if bad:
            name = re.search(r"`(\w+)`", bad[0]["message"]).group(1)
            at0 = {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}
            reply(req, [{"title": "Import `lib::%s`" % name, "kind": "quickfix", "diagnostics": bad[:1],
                         "edit": {"changes": {uri: [{"range": at0, "newText": "use lib::%s;\n" % name}]}}}])
            return
        if uri.endswith("/refused.fk"):
            reply(req, [{"title": "Refused fix", "kind": "quickfix", "command": {"title": "Refused", "command": "fake.none"}}])
            return
        at = {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}
        if uri.endswith("/moved.fk"):
            # jdtls leaves a move to its client and resolves a refused refactoring to no edit at all.
            reply(req, [{"title": "Move...", "kind": "refactor.move",
                         "command": {"title": "Move...", "command": "java.action.applyRefactoringCommand",
                                     "arguments": ["moveType", params, {
                                         "displayName": "Line", "supportedDestinationKinds": ["newFile", "class"]}]}},
                        {"title": "Inline Method", "kind": "refactor.inline"}])
            return
        if "source.organizeImports" in params.get("context", {}).get("only", []):
            reply(req, [{"title": "Organize imports", "kind": "source.organizeImports",
                         "edit": {"changes": {uri: [{"range": at, "newText": "// organized\n"}]}}}])
            return
        only = params.get("context", {}).get("only", [])
        if only == ["refactor"]:
            reply(req, [{"title": "Extract function", "kind": "refactor.extract.function",
                         "edit": {"changes": {uri: [{"range": at, "newText": "fn()\n"}]}}}])
            return
        reply(req, [{"title": "Prefix with underscore", "kind": "quickfix", "isPreferred": True,
                     "edit": {"changes": {uri: [{"range": at, "newText": "_"}]}}},
                    {"title": "Generate getters", "kind": "source.generate.accessors",
                     "edit": {"changes": {uri: [{"range": at, "newText": "get()\n"}]}}}]
              + ([{"title": "Ask first", "kind": "refactor.rewrite",
                   "command": {"title": "Ask first", "command": "fake.form", "arguments": [uri]}}]
                 if lines_of(uri)[0].startswith("ask ") else []))
    elif method == "textDocument/codeLens":
        reply(req, lenses(params["textDocument"]["uri"]))
    elif method == "codeLens/resolve":
        params["command"] = {"title": "2 usages", "command": "fake.usages"}
        reply(req, params)
    elif method == "textDocument/completion":
        pos = params["position"]
        before = lines_of(params["textDocument"]["uri"])[pos["line"]][: pos["character"]]
        while log and os.path.exists(log.name + ".hold_completion"):
            time.sleep(0.02)
        if before.endswith("findByTitleAnd"):
            reply(req, {"isIncomplete": False, "items": [{"label": "findByTitleAndServer", "kind": 2}]})
        elif before.endswith("s"):
            reply(req, {"isIncomplete": False, "items": [
                {"label": "snip", "kind": 15, "insertTextFormat": 2, "sortText": "1",
                 "insertText": "${1:a}+${1:a}=${2:b} $0"}]})
        elif before.endswith("i"):
            reply(req, {"isIncomplete": False, "items": [
                {"label": "imp", "kind": 3, "insertTextFormat": 2, "sortText": "1", "data": "imp",
                 "insertText": "imp(${1:arg})"}]})
        elif before.endswith("q"):
            reply(req, {"isIncomplete": False, "items": [
                {"label": "inl", "filterText": "q", "kind": 3, "sortText": "1",
                 "documentation": {"kind": "markdown", "value": "inline docs"}}]})
        elif before.endswith("m"):
            reply(req, {"isIncomplete": False, "items": [
                {"label": "имя1", "filterText": "m1", "kind": 6, "sortText": "1"},
                {"label": "имя2", "filterText": "m2", "kind": 6, "sortText": "2"}]})
        elif before.endswith("k"):
            asked["at"] = (params["textDocument"]["uri"], pos)
            reply(req, {"isIncomplete": False, "items": [
                {"label": "kot", "kind": 2, "detail": "(x: Int)", "sortText": "1", "insertText": "",
                 "command": {"title": "Apply Completion", "command": "fake.apply", "arguments": [1]}}]})
        elif before.endswith("b"):
            reply(req, {"isIncomplete": False, "items": [
                {"label": "Button", "kind": 7, "sortText": "1", "data": {"module": "mod_one"}},
                {"label": "Button", "kind": 7, "sortText": "1", "data": {"module": "mod_two"}}]})
        elif before.endswith("c"):
            reply(req, {"isIncomplete": False, "items": [
                {"label": "call", "kind": 2, "detail": "(x: i32)", "sortText": "1"},
                {"label": "calm", "kind": 2, "detail": "()", "sortText": "2"}]})
        else:
            reply(req, {"isIncomplete": False, "items": [
                {"label": "alpha", "kind": 5, "detail": "i32", "sortText": "1", "data": "alpha",
                 "commitCharacters": ["(", "."]},
                {"label": "beta", "kind": 2, "detail": "fn()", "sortText": "2", "data": "beta"},
            ]})
    elif method == "completionItem/resolve":
        if log and os.path.exists(log.name + ".slow_resolve"):
            time.sleep(0.5)
        params["documentation"] = {"kind": "markdown", "value": "docs of " + params["label"]}
        params["additionalTextEdits"] = [{"range": {"start": {"line": 0, "character": 0},
                                                    "end": {"line": 0, "character": 0}},
                                          "newText": "use " + (params["data"]["module"] if isinstance(params.get("data"), dict) else "late") + "::" + params["label"] + ";\n"}]
        reply(req, params)
        if log:
            log.write("completionItem/resolved\n")
    elif method == "textDocument/hover":
        line = lines_of(params["textDocument"]["uri"])[params["position"]["line"]]
        m = re.match(r"fn (\w+)", line)
        if line.startswith("Print"):
            value = ("```go\nfunc shop.Print(n store.Note) error\n```\n\nPrints it.\n\n"
                     "[`shop.Print` on pkg.go.dev](https://pkg.go.dev/example.com/store#Note)")
        elif line.startswith("total("):
            value = "```python\ndef total(x)\n```\n\nAdds up.\n\n:param x: the :class:`int`"
        elif line.startswith("data class "):
            value = "```kotlin\n" + line.rstrip() + "\n```\n\n```kotlin\n" + line.rstrip() + "\n```"
        else:
            value = "```rust\nfn " + m.group(1) + "()\n```\n\ndocs of " + m.group(1) if m else "hover text"
        reply(req, {"contents": {"kind": "markdown", "value": value}})
    elif method == "workspace/symbol":
        # As gopls: a name qualified as the query is.
        at = {"start": {"line": 1, "character": 3}, "end": {"line": 1, "character": 7}}
        loc = {"uri": pathlib.Path("store.fk").absolute().as_uri(), "range": at}
        found = [{"name": "store.Note", "kind": 23, "containerName": "example.com/store", "location": loc}]
        reply(req, found if params["query"] == "store.Note" else [])
    elif method in ("textDocument/definition", "textDocument/references"):
        uri = params["textDocument"]["uri"]
        loc = {"uri": uri, "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}}
        told = re.search(r"//def (\d+):(\d+)", lines_of(uri)[params["position"]["line"]])
        if method.endswith("definition") and told:
            at = {"line": int(told.group(1)), "character": int(told.group(2))}
            reply(req, [{"uri": uri, "range": {"start": at, "end": at}}])
        elif method.endswith("definition") and "//nodef" in lines_of(uri)[params["position"]["line"]]:
            reply(req, [])
        elif method.endswith("definition") and "extern" in lines_of(uri)[params["position"]["line"]]:
            root = os.path.dirname(uri[len("file://"):])
            reply(req, [{"uri": "jar:file://" + root + "/lib.jar!/Lib.java", "range": loc["range"]}])
        elif method.endswith("definition"):
            reply(req, [loc])
        elif used := re.search(r"//refs (\S+):(\d+):(\d+)", lines_of(uri)[params["position"]["line"]]):
            at = {"line": int(used.group(2)), "character": int(used.group(3))}
            reply(req, [{"uri": uri[:uri.rindex("/") + 1] + used.group(1), "range": {"start": at, "end": at}}])
        elif log and os.path.exists(log.name + ".refs_fail"):
            os.remove(log.name + ".refs_fail")
            send({"jsonrpc": "2.0", "id": req["id"], "error": {"code": -32803, "message": "still indexing"}})
        elif log and os.path.exists(log.name + ".refs_empty"):
            reply(req, [])
        else:
            decl = {"uri": uri, "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 1}}}
            reply(req, [loc, loc] + ([decl] if params.get("context", {}).get("includeDeclaration") else []))
    elif method == "$/getComponentReferences":
        place = {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}
        reply(req, [{"uri": params[0].replace("Button.svelte", "App.svelte"), "range": place}])
    elif method == "textDocument/signatureHelp":
        reply(req, {"signatures": [{"label": "run(a, b)", "parameters": [{"label": "a"}, {"label": "b"}]}], "activeSignature": 0, "activeParameter": 0})
    elif method == "textDocument/prepareTypeHierarchy":
        uri = params["textDocument"]["uri"]
        n = params["position"]["line"]
        name = re.match(r"class (\w+)", lines_of(uri)[n]).group(1)
        reply(req, [{"name": name, "kind": 5, "uri": uri, "data": uri,
                     "range": {"start": {"line": n, "character": 0}, "end": {"line": n, "character": 1}},
                     "selectionRange": {"start": {"line": n, "character": 6}, "end": {"line": n, "character": 7}}}])
    elif method == "command/resolve":
        given = {a["id"]: a["value"] for a in params.get("formAnswers") or []}
        fields = [
            {"id": "style", "description": "Naming", "required": True,
             "type": {"kind": "enum", "entries": [{"value": "snake", "description": "snake_case"}, {"value": "camel", "description": "camelCase"}]}},
            {"id": "interface", "description": "Interface", "required": True, "type": {"kind": "lazyEnum", "source": "workspaceSymbol", "config": {"kinds": [11]}}},
            {"id": "to", "description": "Destination", "required": True, "type": {"kind": "file", "existence": 3, "type": 1, "filters": ["fk"]}},
            {"id": "name", "description": "New name", "required": True, "type": {"kind": "string"}, "default": "old"},
        ]
        if given.get("name") == "taken":
            fields[3]["error"] = "the name is taken"
        done = len(given) == len(fields) and given["name"] != "taken"
        reply(req, {"command": params["command"], "arguments": params.get("arguments"),
                    "formFields": [] if done else fields, "formAnswers": params.get("formAnswers")})
    elif method == "interactive/listEnum":
        names = ["io.Reader", "io.Writer"]
        reply(req, [{"value": n, "description": "interface " + n} for n in names if params["query"].lower() in n.lower()])
    elif method == "workspace/executeCommand" and params.get("command") == "fake.form":
        reply(req, None)
    elif method == "workspace/executeCommand" and params.get("command") == "fake.apply":
        uri, pos = asked["at"]
        at = {"line": pos["line"], "character": pos["character"]}
        send({"jsonrpc": "2.0", "id": 9001, "method": "workspace/applyEdit", "params": {
            "edit": {"changes": {uri: [{"range": {"start": at, "end": at}, "newText": "ot()"}]}}}})
        reply(req, None)
    elif method == "workspace/executeCommand":
        # fileReferences: every other file in the folder that mentions the file's name, at its first line
        target = params["arguments"][1]["file"]
        stem = os.path.splitext(os.path.basename(target))[0]
        refs = []
        for name in sorted(os.listdir(os.path.dirname(target))):
            path = os.path.join(os.path.dirname(target), name)
            if path != target and stem in open(path).read():
                refs.append({"file": path, "start": {"line": 1, "offset": 1}, "end": {"line": 1, "offset": 5}})
        reply(req, {"body": {"refs": refs}})
    elif method == "textDocument/prepareCallHierarchy":
        uri = params["textDocument"]["uri"]
        n = params["position"]["line"]
        name = re.search(r"fn (\w+)", lines_of(uri)[n]).group(1)
        reply(req, [{"name": name, "kind": 12, "uri": uri, "data": uri,
                     "range": {"start": {"line": n, "character": 0}, "end": {"line": n, "character": 1}},
                     "selectionRange": {"start": {"line": n, "character": 3}, "end": {"line": n, "character": 4}}}])
    elif method == "callHierarchy/incomingCalls":
        uri = params["item"]["uri"]
        name = params["item"]["name"]
        ls = lines_of(uri)
        out = []
        for i, l in enumerate(ls):
            if re.search(r"\b" + name + r"\(", l) and not re.search(r"fn " + name, l):
                j = max(k for k in range(i + 1) if ls[k].lstrip().startswith("fn "))
                caller = re.search(r"fn (\w+)", ls[j]).group(1)
                out.append({"from": {"name": caller, "kind": 12, "uri": uri,
                                     "range": {"start": {"line": j, "character": 0}, "end": {"line": j, "character": 1}},
                                     "selectionRange": {"start": {"line": j, "character": 3}, "end": {"line": j, "character": 4}}},
                            "fromRanges": [{"start": {"line": i, "character": 2}, "end": {"line": i, "character": 3}}]})
        reply(req, out)
    elif method == "callHierarchy/outgoingCalls":
        reply(req, [])
    elif method == "textDocument/implementation":
        # Only of `Shape`, so that the other tests keep their gutters.
        uri = params["textDocument"]["uri"]
        ls = lines_of(uri)
        out = []
        if re.match(r"class Shape\b", ls[params["position"]["line"]]):
            for i, l in enumerate(ls):
                if re.match(r"class \w+ < Shape\b", l):
                    out.append({"uri": uri, "range": {"start": {"line": i, "character": 6}, "end": {"line": i, "character": 7}}})
        reply(req, out)
    elif method == "typeHierarchy/subtypes":
        uri = params["item"]["uri"]
        name = params["item"]["name"]
        out = []
        for i, l in enumerate(lines_of(uri)):
            m = re.match(r"class (\w+) < " + name + r"\b", l)
            if m:
                out.append({"name": m.group(1), "kind": 5, "uri": uri,
                            "range": {"start": {"line": i, "character": 0}, "end": {"line": i, "character": 1}},
                            "selectionRange": {"start": {"line": i, "character": 6}, "end": {"line": i, "character": 7}}})
        reply(req, out)
    elif method == "typeHierarchy/supertypes":
        uri = params["item"]["uri"]
        ls = lines_of(uri)
        n = params["item"]["range"]["start"]["line"]
        base = re.match(r"class \w+ < (\w+)", ls[n])
        out = []
        for i, l in enumerate(ls):
            if base and l.startswith("class " + base.group(1)):
                out.append({"name": base.group(1), "kind": 5, "uri": uri,
                            "range": {"start": {"line": i, "character": 0}, "end": {"line": len(ls) - 1, "character": 0}},
                            "selectionRange": {"start": {"line": i, "character": 6}, "end": {"line": i, "character": 7}}})
        reply(req, out)
    elif method in ("textDocument/prepareRename", "textDocument/documentHighlight", "textDocument/rename"):
        uri = params["textDocument"]["uri"]
        word = word_at(uri, params["position"])
        spans = occurrences(uri, word) if word else []
        if method.endswith("prepareRename"):
            hit = [r for r in spans if r["start"]["line"] == params["position"]["line"]
                   and r["start"]["character"] <= params["position"]["character"] <= r["end"]["character"]]
            reply(req, hit[0] if hit else None)
        elif method.endswith("documentHighlight"):
            reply(req, [{"range": r, "kind": 1} for r in spans])
        else:
            reply(req, {"changes": {uri: [{"range": r, "newText": params["newName"]} for r in spans]}})
    elif method == "shutdown":
        if log and os.path.exists(log.name + ".slow"):
            time.sleep(1)
        reply(req, None)
    elif method == "exit":
        sys.exit(0)
    elif "id" in req:
        reply(req, None)


while True:
    message = read()
    if message is None:
        break
    handle(message)
