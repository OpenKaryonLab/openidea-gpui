#!/usr/bin/env python3
"""Recorded Dart language server widget notifications and property requests."""
import json
import sys

def send(message):
    data = json.dumps(dict(jsonrpc="2.0", **message)).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
    sys.stdout.buffer.flush()

def span(start, end):
    return {"start": {"line": 0, "character": start}, "end": {"line": 0, "character": end}}

while True:
    size = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        if not line.strip():
            break
        if line.lower().startswith(b"content-length:"):
            size = int(line.split(b":")[1])
    request = json.loads(sys.stdin.buffer.read(size))
    method = request.get("method")
    params = request.get("params") or {}
    result = None
    if method == "initialize":
        result = {"capabilities": {"textDocumentSync": 1, "inlayHintProvider": True}}
    elif method == "textDocument/inlayHint":
        result = []
    elif method == "textDocument/didOpen":
        doc = params["textDocument"]
        uri = doc["uri"]
        extent = span(0, len(doc["text"].strip()))
        widget = {"range": extent, "className": "Padding", "kind": "NEW_INSTANCE"}
        send({"method": "dart/textDocument/publishFlutterOutline",
              "params": {"uri": uri, "outline": {"kind": "DART_ELEMENT", "range": extent, "children": [widget]}}})
        send({"method": "dart/textDocument/publishClosingLabels",
              "params": {"uri": uri, "labels": [{"label": "Padding", "range": extent}]}})
    elif method == "dart/textDocument/editableArguments":
        result = {"name": "Padding", "arguments": [{"name": "padding", "type": "int", "hasArgument": True, "value": 1}]}
    elif method == "dart/textDocument/editArgument":
        edit = params["edit"]
        assert edit == {"name": "padding", "newValue": 42}
        uri = params["textDocument"]["uri"]
        changes = {uri: [{"range": span(17, 18), "newText": str(edit["newValue"])}]}
        send({"id": "edit", "method": "workspace/applyEdit", "params": {"edit": {"changes": changes}}})
        result = {}
    if method and "id" in request:
        send({"id": request["id"], "result": result})
