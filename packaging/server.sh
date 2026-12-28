#!/bin/bash
# Usage: packaging/server.sh <os> <arch> [binary]   (os and arch as Rust names them: linux x86_64)
# Writes dist/karyoforge-server-<os>-<arch>.gz and its .sha256 from the release build: the server that
# remote development downloads for a host it has no local build for (ide_tools::server::fetch).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
dist="${DIST:-$(cd "$here/.." && pwd)/dist}"
bin="${3:-${CARGO_TARGET_DIR:-$here/../target}/release/openidea-server}"
name="karyoforge-server-$1-$2.gz"
if [ ! -f "$bin" ] || [ ! -x "$bin" ]; then
  echo "missing executable $bin; run: cargo build --release -p ide-host --bin openidea-server" >&2
  exit 1
fi
mkdir -p "$dist"
gzip -9 -n -c "$bin" > "$dist/$name"
if command -v sha256sum >/dev/null; then sum=(sha256sum); else sum=(shasum -a 256); fi
(cd "$dist" && "${sum[@]}" "$name" > "$name.sha256")
echo "$dist/$name"
