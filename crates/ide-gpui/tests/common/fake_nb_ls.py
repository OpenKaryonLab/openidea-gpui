#!/usr/bin/env python3
"""A small stdio language server that syncs notebooks (LSP 3.17 notebookDocument/*), for the notebook tests.

Every request and notification is appended to $FAKE_LS_LOG as `method <json params>`.
Rules: `def NAME(PARAM: int)` in a cell and `NAME("text")` in a later cell is reported at the argument;
completion offers `add_one` and `total`, and a second `add_one` when the cell says `twin` (resolve adds an import edit on the first line, from `other` for the twin; with `slow` in the cell it answers late); hover answers
`hover of WORD`; definition leads to the cell that defines the word. A closed notebook's diagnostics are not cleared. While a cell says `quiet`, a change publishes nothing.
"""
import json
import os
import re
import sys
import time

docs = {}
order = []
published = set()
slow = [False]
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


def span(row, start, end):
    return {"start": {"line": row, "character": start}, "end": {"line": row, "character": end}}


def definitions():
    found = {}
    for uri in order:
        for n, line in enumerate(docs[uri].split("\n")):
            m = re.match(r"def (\w+)\((\w+): int\)", line)
            if m:
                found[m.group(1)] = (uri, n, m.start(1), m.end(1), m.group(2))
    return found


def publish_all():
    found = definitions()
    for index, uri in enumerate(order):
        out = []
        for n, line in enumerate(docs[uri].split("\n")):
            for m in re.finditer(r"(\w+)\((\"[^\"]*\")\)", line):
                target = found.get(m.group(1))
                if target and order.index(target[0]) < index:
                    out.append({"range": span(n, m.start(2), m.end(2)), "severity": 1, "source": "fake-nb",
                                "message": 'Argument of type "Literal[%s]" cannot be assigned to parameter "%s" of type "int"'
                                % (m.group(2), target[4])})
        if out or uri in published:
            published.add(uri)
            send({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {"uri": uri, "diagnostics": out}})


def word_at(uri, p):
    line = docs[uri].split("\n")[p["line"]]
    for m in re.finditer(r"\w+", line):
        if m.start() <= p["character"] <= m.end():
            return m.group(0)
    return None


def handle(req):
    method, params = req.get("method"), req.get("params") or {}
    if method is None:
        return
    if log:
        log.write(method + " " + json.dumps(params) + "\n")
    if method == "initialize":
        reply(req, {"capabilities": {
            "textDocumentSync": 1,
            "notebookDocumentSync": {"notebookSelector": [{
                "notebook": {"scheme": "file", "notebookType": "jupyter-notebook"},
                "cells": [{"language": "python"}]}]},
            "completionProvider": {"resolveProvider": True, "triggerCharacters": ["."]},
            "hoverProvider": True,
            "definitionProvider": True,
        }})
    elif method == "notebookDocument/didOpen":
        order[:] = [c["document"] for c in params["notebookDocument"]["cells"]]
        for d in params["cellTextDocuments"]:
            docs[d["uri"]] = d["text"]
        publish_all()
    elif method == "notebookDocument/didChange":
        for c in params["change"].get("cells", {}).get("textContent", []):
            docs[c["document"]["uri"]] = c["changes"][-1]["text"]
        if not any("quiet" in text for text in docs.values()):
            publish_all()
    elif method == "notebookDocument/didClose":
        for d in params["cellTextDocuments"]:
            docs.pop(d["uri"], None)
        order[:] = []
    elif method == "textDocument/completion":
        text = docs[params["textDocument"]["uri"]]
        slow[0] = "slow" in text
        items = [
            {"label": "add_one", "kind": 3, "detail": "(n: int) -> int", "sortText": "1", "data": "add_one"},
            {"label": "total", "kind": 6, "sortText": "2"}]
        if "twin" in text:
            items.append({"label": "add_one", "kind": 3, "detail": "(n: int) -> int", "sortText": "1b", "data": "twin"})
        reply(req, {"isIncomplete": False, "items": items})
    elif method == "completionItem/resolve":
        if slow[0]:
            time.sleep(0.8)
        module = "other" if params.get("data") == "twin" else "helpers"
        params["documentation"] = {"kind": "markdown", "value": "docs of " + params["label"]}
        params["additionalTextEdits"] = [{"range": span(0, 0, 0), "newText": "from " + module + " import " + params["label"] + "\n"}]
        reply(req, params)
    elif method == "textDocument/hover":
        word = word_at(params["textDocument"]["uri"], params["position"])
        reply(req, {"contents": {"kind": "markdown", "value": "hover of " + str(word)}})
    elif method == "textDocument/definition":
        target = definitions().get(word_at(params["textDocument"]["uri"], params["position"]))
        reply(req, [{"uri": target[0], "range": span(target[1], target[2], target[3])}] if target else [])
    elif method == "shutdown":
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
