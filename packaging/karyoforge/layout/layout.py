"""Build a Linux client layout from entry traces, or apply it to a new link."""

import argparse
import bisect
import hashlib
from pathlib import Path
import re
import subprocess


def symbols(binary):
    # The unstripped executable contains the exact spellings expected by LLD.
    with subprocess.Popen(["nm", "-nS", "--defined-only", binary], stdout=subprocess.PIPE) as nm:
        for line in nm.stdout:
            fields = line.split()
            if len(fields) == 4 and fields[2] in (b"t", b"T") and fields[3].startswith(b"_R"):
                yield int(fields[0], 16), int(fields[1], 16), fields[3]
        if nm.wait():
            raise SystemExit(f"Cannot read symbols from {binary}")


def fingerprint(name):
    return hashlib.sha256(name).hexdigest()[:16]


def train(symbols, traces):
    # Rank by the earliest first use across runs. Keep worker-only functions too.
    ranks = {}
    for trace in traces:
        for index, address in enumerate(dict.fromkeys(trace)):
            ranks[address] = min(index, ranks.get(address, index))
    addresses = sorted(ranks)
    # Folded aliases can share an entry point. Count each recorded PC once.
    matched = {}
    for start, size, name in symbols:
        pos = bisect.bisect_left(addresses, start)
        if pos < len(addresses) and addresses[pos] < start + size:
            matched[addresses[pos]] = name
    if not matched or len(matched) < len(addresses) * 0.9:
        raise ValueError("Check that the traces came from this training binary")
    found = {}
    for pc, name in matched.items():
        found[name] = min(ranks[pc], found.get(name, ranks[pc]))
    return [fingerprint(name) for name in sorted(found, key=lambda name: (found[name], name))]


def resolve(symbols, profile):
    wanted = set(profile)
    if not wanted or len(profile) != len(wanted) or any(not re.fullmatch("[0-9a-f]{16}", k) for k in wanted):
        raise ValueError("Expected distinct 16-digit hex function IDs")
    found = {}
    pages = set()
    for start, size, name in symbols:
        key = fingerprint(name)
        if key in wanted:
            if key in found and found[key] != name:
                raise ValueError(f"Ambiguous function ID {key}")
            found[key] = name
            pages.update(range(start // 4096, (start + size + 4095) // 4096))
    if len(found) < len(profile) * 0.9:
        raise ValueError("Stale layout. Regenerate it or set KARYOFORGE_LAYOUT=off")
    return [found[key] for key in profile if key in found], len(pages)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="action", required=True)
    capture = modes.add_parser("train")
    capture.add_argument("instrumented", type=Path)
    capture.add_argument("baseline", type=Path)
    capture.add_argument("profile", type=Path)
    capture.add_argument("traces", type=Path, nargs="+")
    for mode in ("order", "verify"):
        command = modes.add_parser(mode)
        command.add_argument("binary", type=Path)
        command.add_argument("profile", type=Path)
        command.add_argument("order", type=Path)
    args = parser.parse_args()
    if args.action == "train":
        traces = [[int(pc, 16) for pc in path.read_bytes().splitlines()] for path in args.traces]
        ids = train(symbols(args.instrumented), traces)
        names, _ = resolve(symbols(args.baseline), ids)
        ids = [fingerprint(name) for name in names]
        with args.profile.open("x", encoding="ascii") as output:
            for start in range(0, len(ids), 8):
                print(*ids[start:start + 8], file=output)
        return
    ids = args.profile.read_text(encoding="ascii").split()
    names, pages = resolve(symbols(args.binary), ids)
    print(f"{args.action}: {len(names)}/{len(ids)} matched functions span {pages} pages (4 KiB)")
    # Keep the first link's count beside the order file. LLD reads only the names.
    baseline = args.order.with_name(args.order.name + ".pages")
    if args.action == "order":
        args.order.write_bytes(b"\n".join(names) + b"\n")
        baseline.write_text(f"{pages}\n", encoding="ascii")
        return
    if names != args.order.read_bytes().splitlines():
        raise SystemExit("Ordered functions changed between links")
    try:
        before = int(baseline.read_text(encoding="ascii"))
    except (OSError, ValueError) as error:
        raise SystemExit(f"Cannot read baseline page count from {baseline}") from error
    if pages >= before:
        raise SystemExit(f"Profiled page count did not decrease ({before} -> {pages}). Check the LLD order file.")


if __name__ == "__main__":
    main()
