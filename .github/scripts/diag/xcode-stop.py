#!/usr/bin/env python3
"""Why the Stop of an xcode run during its build ends differently under macOS /bin/sh.

Runs the run script that ide-run's launch_script() generates (xcode-launch-script.sh, as the unit
test the_log_stream_ends_with_a_failed_or_stopped_build builds it) with the test's xcrun and
xcodebuild stubs, sends SIGINT to its process group during the build, and prints how it ended, for
the script as generated and for variants of its cleanup, each also traced with sh -x."""
import os, pathlib, signal, subprocess, sys, tempfile, time

here = pathlib.Path(__file__).parent
base = (here / "xcode-launch-script.sh").read_text()
MAIN_UNWATCH = 'unwatch() { kill $watcher 2>/dev/null; rm -f "$exits" "$launched"; }\n'
start, end = base.index("unwatch() {\n"), base.index("}\ntrap unwatch EXIT") + 2
variants = {
    "as generated": base,
    "main's unwatch": base[:start] + MAIN_UNWATCH + base[end:],
    "no wait": base.replace('wait "$watcher" 2>/dev/null || :\n', ""),
    "no kill -0 loop": base.replace(base[base.index("for attempt"):base.index("done\nwait") + 5], ""),
    "before the fix (trap - EXIT, no guard)": base.replace(
        base[base.index("unwatch() {\n") : base.index("# Reap")], "unwatch() {\ntrap - EXIT\n"
    ),
}

def stubs(d):
    for tool, body in {
        "xcrun": '[ "$2" = spawn ] || exit 0\necho $$ > "$HOME/watcher"\nwhile :; do sleep 0.05; done\n',
        "xcodebuild": 'while [ ! -f "$HOME/watcher" ]; do sleep 0.02; done\ntouch "$HOME/building"\n[ -z "$FAIL" ] || exit 65\nwhile :; do sleep 0.05; done\n',
    }.items():
        p = d / tool
        p.write_text("#!/bin/sh\n" + body)
        p.chmod(0o755)

def run(script, trace):
    d = pathlib.Path(tempfile.mkdtemp())
    stubs(d)
    env = dict(os.environ, PATH=f"{d}:/usr/bin:/bin", HOME=str(d), FAIL="")
    args = ["/bin/sh"] + (["-x"] if trace else []) + ["-c", script, "xcode-run"]
    p = subprocess.Popen(args, env=env, start_new_session=True, stderr=subprocess.PIPE if trace else None, text=True)
    deadline = time.time() + 10
    while not (d / "building").exists() and time.time() < deadline:
        time.sleep(0.02)
    os.killpg(p.pid, signal.SIGINT)
    try:
        _, err = p.communicate(timeout=20)
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL)
        _, err = p.communicate()
        return "did not end in 20 s", err
    rc = p.returncode
    return (f"killed by {signal.Signals(-rc).name}" if rc < 0 else f"exit code {rc}"), err

print("/bin/sh:", subprocess.run(["/bin/sh", "--version"], capture_output=True, text=True).stdout.splitlines()[:1])
for name, script in variants.items():
    how, _ = run(script, False)
    print(f"{name}: {how}")
how, err = run(base, True)
print(f"as generated, traced: {how}\n--- trace (last 60 lines) ---")
print("\n".join((err or "").splitlines()[-60:]))
