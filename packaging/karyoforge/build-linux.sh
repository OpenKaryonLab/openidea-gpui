#!/bin/bash
# Run in the dedicated builder with the checkout mounted read-only at /input.
set -euo pipefail
cd /work/src
test -f /input/crates/ide-gpui/src/backend.rs
test -n "${CARGO_TARGET_DIR:-}"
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
