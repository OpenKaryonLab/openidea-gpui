#!/bin/bash
# Run in the dedicated builder with the sources mounted read-only at /input.
# A release sets KARYOFORGE_REVISION to the commit exported there with git archive.
# Without it the client and the archive are marked as a dev build.
set -euo pipefail
cd /work/src
test -f /input/crates/ide-gpui/src/backend.rs
test -n "${CARGO_TARGET_DIR:-}"
unset OPENIDEA_BUILD
if [ -n "${KARYOFORGE_REVISION:-}" ]; then
  if [[ ! "$KARYOFORGE_REVISION" =~ ^[0-9a-f]{40}$ ]]; then
    echo "KARYOFORGE_REVISION must be a full commit id" >&2
    exit 1
  fi
  # A checkout can hold changes that its commit does not have.
  if [ -e /input/.git ]; then
    echo "Build a release from a git archive export, not from a checkout" >&2
    exit 1
  fi
  # Compiled into the client, which prints it for --version.
  export OPENIDEA_BUILD="$KARYOFORGE_REVISION"
fi
# Use the Linux filesystem for thousands of compiler inputs. A fresh snapshot
# also prevents old files from surviving source renames between builds.
snapshot="$(mktemp -d /work/snapshot.XXXXXX)"
tar -C /input --exclude='./.git' --exclude='./target' --exclude='./dist' -cf - . | tar -C "$snapshot" -xf -
cd "$snapshot"
rustc --version
python3 packaging/karyoforge/prepare-linux.py
# Keep remote server ABI unchanged. The Trixie desktop uses glibc >= 2.36.
cargo rustc --frozen --release -p ide-gpui --bin openidea-gpui -- -C link-arg=-Wl,-z,pack-relative-relocs
cargo build --frozen --release -p ide-host --bin openidea-server
bash packaging/karyoforge/package-linux.sh
