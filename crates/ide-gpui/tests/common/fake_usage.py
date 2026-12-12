#!/usr/bin/env python3
"""Scripted local Docker output for usage_follows_only_visible_selection."""
import json
import os
from pathlib import Path
import sys

root = Path(os.environ["OPENIDEA_TEST_USAGE_DIR"])
cmd = sys.argv[1]
if cmd == "version":
    if (root / "down").exists():
        sys.exit(1)
    print(json.dumps({"Server": {"Version": "27.0.0"}}))
elif cmd == "ps":
    for key in ("a", "b"):
        if key == "b" and (root / "one").exists():
            continue
        labels = f"com.docker.compose.project=demo,com.docker.compose.service=service-{key}"
        print(json.dumps({"ID": key * 64, "Names": key, "State": "running", "Labels": labels}))
elif cmd == "stats":
    key = sys.argv[-1][0]
    with (root / "calls").open("a") as log:
        log.write(key + "\n")
    cpu = 30 if key == "b" else int((root / "cpu").read_text())
    print(json.dumps({"CPUPerc": f"{cpu}%", "MemUsage": "1MiB / 2GiB",
                      "NetIO": "10MB / 15MB", "BlockIO": "0B / 4KB"}))
elif cmd not in ("image", "volume", "network", "logs", "events"):
    sys.exit(2)
