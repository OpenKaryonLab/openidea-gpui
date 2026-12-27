#!/usr/bin/env python3
"""Local Docker Desktop watcher. Only the container created here may be stopped."""

from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import time

GIB = 1024**3


def check_space(paths, reserve=40, usage=shutil.disk_usage):
    for path in paths:
        if usage(path).free < reserve * GIB:
            raise RuntimeError(f"Less than {reserve} GiB available on {path}")


def docker(*args):
    return sp.check_output(["docker", *args], text=True, timeout=30).strip()


def watch(args, paths, reserve=40):
    check_space(paths, reserve)
    cid = docker("create", "--init", "--restart=no", "--pull=never", "--network=none",
                 "--read-only", "--cap-drop=ALL", "--security-opt=no-new-privileges",
                 "--log-opt=max-size=4m", "--log-opt=max-file=2", *args)
    if not re.fullmatch("[0-9a-f]{64}", cid):
        raise RuntimeError("Unexpected container ID")
    print(cid, flush=True)
    try:
        check_space(paths, reserve)
        docker("start", cid)
        while True:
            check_space(paths, reserve)
            state = docker("inspect", "-f", "{{.State.Status}} {{.State.ExitCode}}", cid)
            status, code = state.split()
            if status == "exited":
                return int(code)
            if status != "running":
                raise RuntimeError(f"Unexpected container state {status}")
            time.sleep(2)
    except BaseException:
        docker("stop", "--timeout=5", cid)
        raise


if __name__ == "__main__":
    if len(sys.argv) < 3 or not Path(sys.argv[1]).is_file():
        raise SystemExit("Expected path to the Docker data disk and docker create arguments")
    data = Path(sys.argv[1]).resolve(strict=True)
    sys.exit(watch(sys.argv[2:], {data.anchor, Path.cwd().anchor}))
