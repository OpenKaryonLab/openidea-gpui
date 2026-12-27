#!/usr/bin/env python3
"""Verify hard filesystem limits and serialize an offline Linux build."""

import fcntl
import os
from pathlib import Path
import sys

GIB = 1024**3
BUDGET = {"/work": 8, "/work/release670": 22, "/work/check": 15, "/tmp": 5}


def verify(paths=BUDGET):
    devices = {os.stat("/").st_dev}
    for name, limit in paths.items():
        path = Path(name)
        if path.resolve(strict=True) != path:
            raise ValueError(f"{path}: unexpected link")
        device = path.stat().st_dev
        if device in devices:
            raise ValueError(f"{path}: expected an independent filesystem")
        devices.add(device)
        usage = os.statvfs(path)
        capacity = usage.f_frsize * usage.f_blocks
        if not 0 < capacity <= limit * GIB:
            raise ValueError(f"{path}: capacity exceeds {limit} GiB")
        free = usage.f_frsize * usage.f_bavail
        print(f"{path}: {free / GIB:.2f} GiB available of {capacity / GIB:.2f}", flush=True)


def lock(directory):
    fd = os.open(directory, os.O_DIRECTORY | os.O_RDONLY)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        os.set_inheritable(fd, True)
        return fd
    except BaseException:
        os.close(fd)
        raise


def main(args):
    if not args:
        raise SystemExit("Expected a build command")
    if not os.statvfs("/").f_flag & os.ST_RDONLY:
        raise SystemExit("Expected a read-only container root")
    verify()
    try:
        lock("/work")
    except BlockingIOError:
        raise SystemExit("Another build is using this workspace")
    os.environ.update(CARGO_INCREMENTAL="0", CARGO_PROFILE_TEST_DEBUG="0",
                      CARGO_PROFILE_DEV_DEBUG="0", TMPDIR="/tmp", HOME="/work/home")
    Path("/work/home").mkdir(exist_ok=True)
    os.execvp(args[0], args)


if __name__ == "__main__":
    main(sys.argv[1:])
