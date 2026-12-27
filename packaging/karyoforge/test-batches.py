#!/usr/bin/env python3
"""Run the IDE tests in small groups inside a disposable, size-limited target."""
import argparse
import json
import os
from pathlib import Path
import subprocess

import bounded


def integrations():
    data = subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--frozen", "--format-version=1"]
    )
    package, = [p for p in json.loads(data)["packages"] if p["name"] == "ide-gpui"]
    return sorted(t["name"] for t in package["targets"] if t["kind"] == ["test"])


def test_output(event, expected, target):
    if event.get("reason") != "compiler-artifact" or not event.get("executable"):
        return None
    if not event["profile"]["test"] or event["target"]["name"] not in expected:
        return None
    if not set(event["target"]["kind"]).intersection({"test", "lib", "bin"}):
        return None
    path = Path(event["executable"])
    if path.resolve(strict=True) != path or not path.is_relative_to(target / "debug"):
        raise ValueError(f"Unexpected test executable {path}")
    if not path.is_file() or path not in map(Path, event["filenames"]):
        raise ValueError(f"Unverified test executable {path}")
    return path


def run_group(options, names, target):
    cmd = ["cargo", "test", "--frozen", "-p", "ide-gpui",
           "--message-format=json-render-diagnostics", *options]
    print("Running", *options, flush=True)
    outputs = set()
    with subprocess.Popen(cmd, stdout=subprocess.PIPE, text=True) as proc:
        for line in proc.stdout:
            try:
                event = json.loads(line)
            except ValueError:
                print(line, end="")
                continue
            if isinstance(event, dict):
                path = test_output(event, names, target)
                if path:
                    outputs.add(path)
        code = proc.wait()
    if code:
        raise subprocess.CalledProcessError(code, cmd)
    if names and len(outputs) != len(names):
        raise RuntimeError(f"Expected {len(names)} test executables, found {len(outputs)}")
    for path in sorted(outputs):
        path.unlink()
    print("Passed", *options, "released", len(outputs), "test executables", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--batch", type=int, default=1, choices=range(1, 4))
    parser.add_argument("--full", action="store_true")
    parser.add_argument("tests", nargs="*")
    args = parser.parse_args()
    bounded.verify()
    target = Path("/work/check")
    if os.environ.get("CARGO_TARGET_DIR") != str(target):
        parser.error("Use a disposable CARGO_TARGET_DIR=/work/check")
    tests = integrations()
    if args.full and args.tests or set(args.tests) - set(tests):
        parser.error("Choose --full or explicit integration target names")
    if not args.tests:
        run_group(["--lib"], {"ide_gpui"}, target)
    if args.full:
        run_group(["--bin", "openidea-gpui"], {"openidea-gpui"}, target)
    names = tests if args.full else args.tests
    for start in range(0, len(names), args.batch):
        group = names[start:start + args.batch]
        run_group([item for name in group for item in ("--test", name)], set(group), target)
    if args.full:
        run_group(["--doc"], set(), target)


if __name__ == "__main__":
    main()
