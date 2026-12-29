#!/usr/bin/env python3
"""A scripted ACP agent (newline-delimited JSON-RPC on stdio) for the Agent window's tests.

The first word of a prompt picks what the agent does:

- (anything else) streams a reply in two chunks, then asks permission to run `echo hi`: allowed,
  the tool call completes with its output and the agent says "Done."; rejected, the tool call
  fails and the agent reports the denial.
- `echo <text>`: replies "You said: <text>", listing the files sent with the prompt.
- `markdown`: replies with a heading, a list, a fenced code block and a `README.md:1` link.
- `confirm`: asks to run `touch a.txt` because the user's own hook wants it, then "Confirmed: <option>".
- `edit <path> <text>`: writes <text> as the file's only line, reported as an edit with its diff.
- `plan`: a thought, a plan, then a reply.
- `slow [n]`: streams `tick 1`… `tick n` (default 40) 0.1 s apart; stops early when cancelled.
- `ask`: an AskUserQuestion permission (which colour?), then "You picked <answer>.".
- `form`: an elicitation form (name, size), then "Form: <answer>".
- `async [n]`: asks a non-blocking question (which colour?) and keeps working like `slow`; the reply,
  steered into the turn or sent after it, is answered "Answer: <reply>".
- `usage`: reports a context window use of 150000 of 200000 tokens costing $0.42, then replies.
- `background`: starts a background task (`npm run watch`) that runs until it is stopped.
- `retry [s]`: reports a pending API retry (attempt 2/5, Overloaded), waits `s` seconds (2), then replies.
- `limits`: reports the account's usage limits (5-hour at 85%, weekly at 12%).
- `suggest <text>`: replies, then suggests <text> as the next message.
- `fail`: the prompt fails with an error.
- `session/load` replays the Claude Code transcript of the session found under CLAUDE_CONFIG_DIR, if any.
- The continuation prompt a resumed task sends (it opens with "The previous turn was interrupted") is answered
  "Picked up where I left off.".

Every session offers slash commands (`/review`, `/explain <topic>`) and four settings (model,
mode, effort and the ultracode switch). It can fork a session, roll back turns, and take messages into a running turn (an
`echo` one is answered there; a `wait` one waits for the next tick of `slow`). Every message it receives goes to the file named by its first argument (or FAKE_ACP_LOG) when given.
"""
import glob
import json
import os
import queue
import sys
import threading
import time

LOG = sys.argv[1] if len(sys.argv) > 1 else os.environ.get("FAKE_ACP_LOG")
NAME = os.environ.get("FAKE_ACP_NAME", "fake-acp")
next_id = 1000
cancelled = set()
waiting = []  # steered messages not taken yet
config = {"model": "fast", "mode": "default", "effort": "medium", "ultracode": False}
COMMANDS = [
    {"name": "review", "description": "Review the current changes"},
    {"name": "explain", "description": "Explain a topic", "input": {"hint": "topic"}},
]


def log(message):
    if not LOG:
        return
    line = json.dumps(message) + "\n"
    if os.name != "nt":
        with open(LOG, "a") as f:
            f.write(line)
        return
    # The agents of one test share the log, and appending is not atomic on Windows: one line replaced another.
    import msvcrt
    with open(LOG + ".lock", "a+b") as lock:
        lock.seek(0)
        msvcrt.locking(lock.fileno(), msvcrt.LK_LOCK, 1)
        try:
            with open(LOG, "a") as f:
                f.write(line)
        finally:
            lock.seek(0)
            msvcrt.locking(lock.fileno(), msvcrt.LK_UNLCK, 1)


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def update(session, body):
    send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": body}})


def say(session, text):
    update(session, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})


class Reader:
    """Reads stdin a line at a time, with a timeout. A thread reads, as select() takes no pipe on Windows."""

    def __init__(self):
        self.lines = queue.Queue()
        threading.Thread(target=self.pump, daemon=True).start()

    def pump(self):
        for line in sys.stdin.buffer:
            self.lines.put(line)
        self.lines.put(None)

    def poll(self, timeout=None):
        while True:
            try:
                line = self.lines.get(timeout=timeout)
            except queue.Empty:
                return None
            if line is None:
                sys.exit(0)
            if line.strip():
                break
        message = json.loads(line)
        log(message)
        return message


reader = Reader()


def read():
    return reader.poll()


def config_options():
    def select_option(id, name, category, values):
        return {"id": id, "name": name, "category": category, "type": "select", "currentValue": config[id],
                "options": [{"value": v, "name": n} for v, n in values]}

    return [
        select_option("model", "Model", "model", [("fast", "Fast Model"), ("smart", "Smart Model")]),
        select_option("mode", "Mode", "mode", [("default", "Default"), ("plan", "Plan")]),
        select_option("effort", "Effort", "thought_level", [("low", "Low"), ("medium", "Medium"), ("high", "High")]),
        {"id": "ultracode", "name": "Ultracode", "category": "model_config", "type": "boolean",
         "currentValue": config["ultracode"], "description": "Run a dynamic workflow on every task, at any effort level"},
    ]


def answer(message):
    """Answers a request that is not a prompt, and notes cancellations."""
    method = message.get("method")
    if method == "session/cancel":
        cancelled.add(message["params"]["sessionId"])
        return
    if "id" not in message or method is None:
        return
    if method == "initialize":
        result = {
            "protocolVersion": 1,
            "agentCapabilities": {
                "loadSession": True,
                "promptCapabilities": {"image": True, "embeddedContext": True},
                "sessionCapabilities": {"fork": {}, "list": {}},
                "_meta": {"openidea": {"rollback": True, "steer": True, "steerWaits": True, "backgroundTasks": True, "contextUsage": True}},
            },
            "agentInfo": {"name": NAME, "version": "1.2.3"},
            "authMethods": [],
        }
    elif method == "session/list":
        params = message["params"]
        if LOG and os.path.exists(LOG + ".offline"):
            send({"jsonrpc": "2.0", "id": message["id"], "error": {"code": -32603, "message": "unavailable"}})
            return
        if LOG and os.path.exists(LOG + ".delayed"):
            time.sleep(0.3)
        second = params.get("cursor") == "older"
        rows = [{"sessionId": "saved-%03d" % i, "title": "History %03d" % i,
                 "cwd": params["cwd"], "updatedAt": "2026-01-01T00:00:00Z"}
                for i in reversed(range(75, 125) if second else range(75))]
        result = {"sessions": rows}
        if not second:
            rows.append({"sessionId": "outside", "title": "Private", "cwd": os.path.dirname(params["cwd"])})
            result["nextCursor"] = "older"
    elif method == "session/new":
        result = {"sessionId": "scripted-1", "configOptions": config_options()}
        send({"jsonrpc": "2.0", "id": message["id"], "result": result})
        update("scripted-1", {"sessionUpdate": "available_commands_update", "availableCommands": COMMANDS})
        return
    elif method == "_openidea/rollback":
        result = {}
    elif method == "_openidea/steer":
        params = message["params"]
        texts = [b.get("text", "") for b in params.get("prompt") or [] if b.get("type") == "text"]
        text = texts[-1].strip() if texts else ""
        if text.startswith("wait "):
            waiting.append(params["id"])
            result = {"waits": True}
        else:
            reply_to(params["sessionId"], text)
            result = {}
    elif method == "_openidea/context_usage":
        result = {
            "categories": [
                {"name": "System prompt", "tokens": 3000, "kind": None, "group": "System"},
                {"name": "Messages", "tokens": 9000, "kind": None, "group": "User Context"},
                {"name": "Free space", "tokens": 188000, "kind": "free"},
            ],
            "totalTokens": 12000,
            "maxTokens": 200000,
            "model": "scripted-model",
            "isAutoCompactEnabled": True,
            "autoCompactThreshold": None,
        }
    elif method == "_openidea/stop_task":
        params = message["params"]
        background.pop(params["taskId"], None)
        update(params["sessionId"], {"sessionUpdate": "openidea_background_tasks", "tasks": list(background.values())})
        result = {}
    elif method == "session/fork":
        result = {"sessionId": "scripted-fork", "configOptions": config_options()}
    elif method in ("session/load", "session/resume"):
        if LOG and os.path.exists(LOG + ".reject-load"):
            send({"jsonrpc": "2.0", "id": message["id"], "error": {"code": -32603, "message": "rejected"}})
            return
        if method == "session/load":
            replay(message["params"]["sessionId"])
        result = {"configOptions": config_options()}
    elif method == "session/set_config_option":
        params = message["params"]
        config[params["configId"]] = params["value"]
        result = {"configOptions": config_options()}
    else:
        send({"jsonrpc": "2.0", "id": message["id"], "error": {"code": -32601, "message": "not supported"}})
        return
    send({"jsonrpc": "2.0", "id": message["id"], "result": result})


def request(method, params):
    """Sends a request to the client and returns its response, answering what arrives meanwhile."""
    global next_id
    next_id += 1
    asked = next_id
    send({"jsonrpc": "2.0", "id": asked, "method": method, "params": params})
    while True:
        message = read()
        if message.get("id") == asked and "method" not in message:
            return message
        answer(message)


def ask_permission(session, tool_call, options):
    """Returns the chosen option id (None when cancelled)."""
    reply = request("session/request_permission", {"sessionId": session, "toolCall": tool_call, "options": options})
    outcome = (reply.get("result") or {}).get("outcome") or {}
    return outcome.get("optionId") if outcome.get("outcome") == "selected" else None


ALLOW_DENY = [
    {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
    {"optionId": "allow-always", "name": "Always Allow", "kind": "allow_always"},
    {"optionId": "reject", "name": "Deny", "kind": "reject_once"},
]


def default_turn(session):
    say(session, "Hello from ")
    say(session, "the scripted agent.")
    update(session, {"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run echo hi", "kind": "execute",
                     "status": "pending", "rawInput": {"command": "echo hi"}})
    tool = {"toolCallId": "t1", "title": "Run echo hi", "kind": "execute", "rawInput": {"command": "echo hi"}}
    if ask_permission(session, tool, ALLOW_DENY[:1] + ALLOW_DENY[2:]) == "allow":
        update(session, {"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
                         "content": [{"type": "content", "content": {"type": "text", "text": "hi"}}],
                         "rawOutput": "hi"})
        say(session, " Done.")
    else:
        update(session, {"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "failed"})
        say(session, " The user denied running echo hi.")


def confirm(session):
    tool = {"toolCallId": "c1", "title": "Run touch a.txt", "kind": "execute", "rawInput": {"command": "touch a.txt"}}
    reply = request("session/request_permission", {
        "sessionId": session, "toolCall": tool, "options": ALLOW_DENY[:1] + ALLOW_DENY[2:],
        "_meta": {"explicitAsk": {"reason": "confirm this command"}},
    })
    outcome = (reply.get("result") or {}).get("outcome") or {}
    say(session, f"Confirmed: {outcome.get('optionId')}.")


MARKDOWN = """# Summary

The entry point is `main`:

- reads the config
- starts the **server**

```rust
fn main() {
    println!("hi");
}
```

See README.md:1 for details.
"""


def edit(session, cwd, rest):
    path, _, text = rest.partition(" ")
    full = path if os.path.isabs(path) else os.path.join(cwd, path)
    # As written, without the platform's line endings: the diff and the file say the same.
    old = open(full, newline="").read() if os.path.exists(full) else None
    new = text.replace("\\n", "\n") + "\n"
    update(session, {"sessionUpdate": "tool_call", "toolCallId": "e1", "title": f"Edit {path}", "kind": "edit",
                     "status": "in_progress", "locations": [{"path": full}]})
    os.makedirs(os.path.dirname(full) or ".", exist_ok=True)
    with open(full, "w", newline="") as f:
        f.write(new)
    update(session, {"sessionUpdate": "tool_call_update", "toolCallId": "e1", "status": "completed",
                     "content": [{"type": "diff", "path": full, "oldText": old, "newText": new}]})
    say(session, f"Edited {path}.")


def slow(session, rest, pause_at=4):
    count = int(rest) if rest.strip().isdigit() else 40
    gate = LOG and os.path.splitext(LOG)[0] + ".hold"
    for n in range(1, count + 1):
        # The tab test observes three streamed ticks before closing it. Keep servicing the
        # running turn while the UI answers a question or sends a queued prompt.
        while n == pause_at and gate and os.path.isfile(gate):
            message = reader.poll(0.05)
            if message is not None:
                answer(message)
            if session in cancelled:
                return "cancelled"
        while n >= pause_at and waiting:
            send({"jsonrpc": "2.0", "method": "_openidea/steer_taken", "params": {"sessionId": session, "id": waiting.pop(0)}})
        message = reader.poll(0.1)
        while message is not None:
            answer(message)
            message = reader.poll(0)
        if session in cancelled:
            return "cancelled"
        say(session, f"tick {n}\n")
    return "end_turn"


def ask(session):
    questions = [{
        "header": "Colour",
        "question": "Which colour?",
        "multiSelect": False,
        "options": [{"label": "Red", "description": "Warm"}, {"label": "Blue", "description": "Cool"}],
    }]
    tool = {"toolCallId": "q1", "title": "AskUserQuestion", "kind": "other", "_meta": {"questions": questions}}
    reply = request("session/request_permission", {"sessionId": session, "toolCall": tool, "options": [
        {"optionId": "answer", "name": "Answer", "kind": "allow_once"},
        {"optionId": "reject", "name": "Skip", "kind": "reject_once"},
    ]})
    outcome = (reply.get("result") or {}).get("outcome") or {}
    picked = outcome.get("optionId")
    meta = (reply.get("result") or {}).get("_meta") or {}
    answers = meta.get("answers") or outcome.get("_meta", {}).get("answers")
    say(session, f"You picked {json.dumps(answers) if answers else picked}.")


def form(session):
    reply = request("elicitation/create", {
        "sessionId": session,
        "mode": "form",
        "message": "Project details",
        "requestedSchema": {
            "type": "object",
            "properties": {
                "name": {"type": "string", "title": "Name"},
                "size": {"type": "string", "title": "Size", "enum": ["small", "large"]},
            },
            "required": ["name"],
        },
    })
    say(session, "Form: " + json.dumps(reply.get("result")))


# The background tasks the session runs, by id.
background = {}


def wait(seconds):
    """Waits without output, answering what arrives meanwhile."""
    for _ in range(int(seconds * 10)):
        message = reader.poll(0.1)
        while message is not None:
            answer(message)
            message = reader.poll(0)


QUESTION_REPLY = "<send_user_message_question_reply>"


def reply_to(session, text):
    """Answers a message that joined a running turn, or a question reply."""
    if text.startswith(QUESTION_REPLY):
        say(session, "Answer: " + text[len(QUESTION_REPLY):].split("<")[0].strip())
    elif text.startswith("echo "):
        say(session, "You said: " + text[5:])
    else:
        say(session, "Noted: " + text)


asked = 0


def ask_async(session, rest):
    global asked
    asked += 1
    update(session, {"sessionUpdate": "user_question", "id": f"aq{asked}", "title": "A quick question", "questions": [{
        "answerKey": "colour",
        "header": "Colour",
        "question": "Which colour?",
        "multiSelect": False,
        "options": [{"label": "Red", "description": "Warm"}, {"label": "Blue", "description": "Cool"}],
    }]})
    return slow(session, rest, pause_at=1)


def replay(session):
    """Replays a Claude Code transcript of `session` under CLAUDE_CONFIG_DIR, as an agent loading it does."""
    config = os.environ.get("CLAUDE_CONFIG_DIR")
    if not config:
        return
    for path in glob.glob(os.path.join(config, "projects", "*", session + ".jsonl")):
        with open(path) as f:
            for line in f:
                entry = json.loads(line)
                content = (entry.get("message") or {}).get("content")
                if isinstance(content, list):
                    content = "\n".join(b.get("text", "") for b in content if b.get("type") == "text")
                if not content or entry.get("type") not in ("user", "assistant"):
                    continue
                kind = "user_message_chunk" if entry["type"] == "user" else "agent_message_chunk"
                update(session, {"sessionUpdate": kind, "content": {"type": "text", "text": content}})


CONTINUATION = "The previous turn was interrupted"


def prompt(message):
    session = message["params"]["sessionId"]
    blocks = message["params"].get("prompt") or []
    # The user's message is the last text block; context the client adds (a `!` command's output) comes before it.
    context = lambda b: (b.get("_meta") or {}).get("openidea", {}).get("editorContext")
    texts = [b.get("text", "") for b in blocks if b.get("type") == "text" and not context(b)]
    text = texts[-1].strip() if texts else ""
    files = [b.get("resource", {}).get("uri") or b.get("uri") for b in blocks if b.get("type") in ("resource", "resource_link")]
    word, _, rest = text.partition(" ")
    cwd = os.getcwd()
    stop = "end_turn"
    if word == "echo":
        say(session, "You said: " + rest + ("" if not files else " (files: " + ", ".join(f for f in files if f) + ")"))
    elif word == "suggest":
        say(session, "Done.")
        update(session, {"sessionUpdate": "prompt_suggestions_update",
                         "suggestions": [{"prompt": [{"type": "text", "text": rest}]}]})
    elif word == "confirm":
        confirm(session)
    elif word == "markdown":
        say(session, MARKDOWN[:40])
        say(session, MARKDOWN[40:])
    elif word == "edit":
        edit(session, cwd, rest)
    elif word == "compete":
        edit(session, cwd, "shared.txt " + NAME)
        stop = slow(session, "5", pause_at=1)
    elif word == "plan":
        update(session, {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "Thinking it over.\nSecond line."}})
        update(session, {"sessionUpdate": "plan", "entries": [
            {"content": "Read the code", "status": "completed", "priority": "medium"},
            {"content": "Write the fix", "status": "in_progress", "priority": "medium"},
            {"content": "Run the tests", "status": "pending", "priority": "medium"},
        ], **({"explanation": rest} if rest else {})})
        say(session, "Planned.")
    elif word == "slow":
        stop = slow(session, rest)
    elif word == "stream":
        stop = slow(session, rest, pause_at=11)
    elif word == "ask":
        ask(session)
    elif word == "async":
        stop = ask_async(session, rest)
    elif text.startswith(QUESTION_REPLY):
        reply_to(session, text)
    elif word == "form":
        form(session)
    elif word == "notice":
        update(session, {"sessionUpdate": "notice", "title": "Memory injected", "description": rest,
                         "severity": "warning"})
    elif word == "compact":
        meta = {"openidea": {"compaction": {"preTokens": 120000, "postTokens": 32000}}}
        update(session, {"sessionUpdate": "tool_call", "toolCallId": "k1", "title": "Compact conversation",
                         "kind": "other", "status": "in_progress", "_meta": {"openidea": {"compaction": {}}}})
        update(session, {"sessionUpdate": "tool_call_update", "toolCallId": "k1", "status": "completed", "_meta": meta})
        update(session, {"sessionUpdate": "tool_call", "toolCallId": "k2", "title": "Compact conversation",
                         "kind": "other", "status": "in_progress", "_meta": {"openidea": {"compaction": {}}}})
        update(session, {"sessionUpdate": "tool_call_update", "toolCallId": "k2", "status": "failed",
                         "content": [{"type": "content", "content": {"type": "text", "text": "No quota"}}],
                         "_meta": {"openidea": {"compaction": {}}}})
        say(session, "Compacted.")
    elif word == "background":
        background["bg1"] = {"task_id": "bg1", "task_type": "local_bash", "description": "npm run watch"}
        if rest == "two":
            background["bg2"] = {"task_id": "bg2", "task_type": "local_bash", "description": "npm run lint"}
        update(session, {"sessionUpdate": "openidea_background_tasks", "tasks": list(background.values())})
        say(session, "Started a watcher.")
    elif word == "retry":
        update(session, {"sessionUpdate": "openidea_retry", "attempt": 2, "maxRetries": 5, "retryDelayMs": 30000,
                         "error": "Overloaded"})
        wait(float(rest) if rest.strip() else 2)
        say(session, "Recovered.")
    elif word == "limits":
        update(session, {"sessionUpdate": "openidea_limits", "limits": [
            {"window": "five_hour", "usedPercent": 85, "resetsMs": time.time() * 1000 + 2 * 3600 * 1000},
            {"window": "seven_day", "usedPercent": 12},
        ]})
        say(session, "Limits.")
    elif word == "usage":
        update(session, {"sessionUpdate": "usage_update", "used": 150000, "size": 200000,
                         "cost": {"amount": 0.42, "currency": "USD"}})
        say(session, "Counted.")
    elif text.startswith("Write a commit message"):
        say(session, "```\nAdd the scripted notes\n\nThe agent read " + str(text.count("diff --git")) + " file diff(s).\n```")
    elif text.startswith(CONTINUATION):
        say(session, "Picked up where I left off.")
    elif word == "fail":
        send({"jsonrpc": "2.0", "id": message["id"], "error": {"code": -32000, "message": "scripted failure"}})
        return
    else:
        default_turn(session)
    cancelled.discard(session)
    send({"jsonrpc": "2.0", "id": message["id"], "result": {"stopReason": stop}})


while True:
    message = read()
    if message.get("method") == "session/prompt":
        prompt(message)
    else:
        answer(message)
