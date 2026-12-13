#!/usr/bin/env python3
"""Usage: test-summary.py <title> <log>...

Reads the output of .github/scripts/cargo-test-each.sh and prints a Markdown summary: tests passed, failed
and ignored, the targets that did not build or crashed, and each failed test. Also writes <log>.tsv with
one line per test target: status, target, passed, failed, ignored, skipped by the list, failed tests.
"""
import re
import sys

ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
STAMP = re.compile(r"^\d{4}-\d\d-\d\dT[\d:.]+Z ")
RESULT = re.compile(r"test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored")
FAILED_TEST = re.compile(r"^test (\S+) \.\.\. FAILED")
FAILED_TARGET = re.compile(r"^(?:::error::|##\[error\])failed: (.*?)(?: \((build|list|selection)\))?$")
# The tee'd log has workflow commands, a downloaded job log has them rewritten.
GROUP = re.compile(r"^(?:::group::|##\[group\])(\S+ --(?:lib|doc|test \S+|bin \S+))\s*$")


def parse(path):
    targets = {}
    order = []
    current = None
    with open(path, encoding="utf-8", errors="replace") as log:
        for raw in log:
            line = STAMP.sub("", ANSI.sub("", raw.rstrip("\r\n")))
            m = GROUP.match(line)
            if m:
                current = m.group(1).strip()
                if current not in targets:
                    order.append(current)
                    targets[current] = {"passed": 0, "failed": 0, "ignored": 0, "tests": [], "status": "ran", "results": 0, "skipped": 0}
                continue
            m = FAILED_TARGET.match(line)
            if m:
                name, why = m.group(1), m.group(2)
                t = targets.setdefault(name, {"passed": 0, "failed": 0, "ignored": 0, "tests": [], "status": "ran", "results": 0, "skipped": 0})
                if name not in order:
                    order.append(name)
                t["status"] = why or "failed"
                continue
            if current is None:
                continue
            t = targets[current]
            m = RESULT.search(line)
            if m:
                t["results"] += 1
                t["passed"] += int(m.group(2))
                t["failed"] += int(m.group(3))
                t["ignored"] += int(m.group(4))
                continue
            if line.startswith("skipped: "):
                t["skipped"] += len(line.split()) - 1
                continue
            m = FAILED_TEST.match(line)
            if m and m.group(1) not in t["tests"]:
                t["tests"].append(m.group(1))
    for t in targets.values():
        if t["status"] == "failed" and t["failed"] == 0:
            # Failed without a failing test: the binary crashed, timed out or its run did not finish.
            t["status"] = "crashed"
        elif t["status"] == "ran":
            t["status"] = "ok"
    return [(name, targets[name]) for name in order]


def main():
    title, logs = sys.argv[1], sys.argv[2:]
    rows = []
    for path in logs:
        parsed = parse(path)
        with open(path + ".tsv", "w", encoding="utf-8") as out:
            for name, t in parsed:
                out.write("\t".join([t["status"], name, str(t["passed"]), str(t["failed"]), str(t["ignored"]), str(t["skipped"]), " ".join(t["tests"])]) + "\n")
        rows += parsed
    passed = sum(t["passed"] for _, t in rows)
    failed = sum(t["failed"] for _, t in rows)
    ignored = sum(t["ignored"] for _, t in rows)
    skipped = sum(t["skipped"] for _, t in rows)
    broken = [(n, t) for n, t in rows if t["status"] in ("build", "list", "selection", "crashed")]
    print(f"### {title}\n")
    print(f"{len(rows)} test targets: **{passed} passed, {failed} failed, {ignored} ignored, {skipped} skipped by the list**, "
          f"{len(broken)} targets did not build or did not finish.\n")
    bad = [(n, t) for n, t in rows if t["status"] != "ok"]
    if bad:
        print("| target | status | passed | failed | failed tests |")
        print("|---|---|---|---|---|")
        for name, t in bad:
            tests = "<br>".join(f"`{x}`" for x in t["tests"]) or "—"
            print(f"| `{name}` | {t['status']} | {t['passed']} | {t['failed']} | {tests} |")
        print()
    # Unfinished runs (a timeout or a cancel) leave groups without a result line.
    unfinished = [n for n, t in rows if t["status"] == "ok" and t["results"] == 0]
    if unfinished:
        print("Targets without a result line (every test skipped by the list, or still running when the step ended): " +
              ", ".join(f"`{n}`" for n in unfinished) + "\n")


if __name__ == "__main__":
    main()
