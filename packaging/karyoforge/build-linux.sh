#!/bin/bash
# Run in the dedicated builder with the sources mounted read-only at /input.
# A release sets KARYOFORGE_REVISION to the commit exported there with git archive.
# Without it the client and the archive are marked as a dev build.
set -euo pipefail
input="${KARYOFORGE_INPUT:-/input}"
work="${KARYOFORGE_WORK:-/work}"
test -f "$input/crates/ide-gpui/src/backend.rs"
test -n "${CARGO_TARGET_DIR:-}"
# Use the same code generation profile on CI and in the local builder.
# The checked function order depends on these settings.
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_PROFILE_RELEASE_LTO=off
unset OPENIDEA_BUILD
if [ -n "${KARYOFORGE_REVISION:-}" ]; then
  if [[ ! "$KARYOFORGE_REVISION" =~ ^[0-9a-f]{40}$ ]]; then
    echo "KARYOFORGE_REVISION must be a full commit id" >&2
    exit 1
  fi
  # A checkout can hold changes that its commit does not have.
  if [ -e "$input/.git" ]; then
    echo "Build a release from a git archive export, not from a checkout" >&2
    exit 1
  fi
  # Compiled into the client, which prints it for --version.
  export OPENIDEA_BUILD="$KARYOFORGE_REVISION"
fi
# Use the Linux filesystem for thousands of compiler inputs. A fresh snapshot
# also prevents old files from surviving source renames between builds.
snapshot="$(mktemp -d "$work/snapshot.XXXXXX")"
trap 'rm -rf -- "$snapshot"' EXIT
tar -C "$input" --exclude='./.git' --exclude='./target' --exclude='./dist' -cf - . | tar -C "$snapshot" -xf -
cd "$snapshot"
rustc --version
python3 packaging/karyoforge/prepare-linux.py
# Keep remote server ABI unchanged. The Trixie desktop uses glibc >= 2.36.
cargo rustc --frozen --release -p ide-gpui --bin openidea-gpui -- -C link-arg=-Wl,-z,pack-relative-relocs
# Apply the order only to the client. Relink the binary crate, reusing all libraries.
client="$CARGO_TARGET_DIR/release/openidea-gpui"
layout=packaging/karyoforge/layout
profile="$layout/linux-x86_64.ids"
case "${KARYOFORGE_LAYOUT:-auto}" in
  off) ;;
  auto)
    if [[ "$(uname -m)" == x86_64 && "${RUSTFLAGS:-}" == *-fuse-ld=lld* ]]; then
      order="$snapshot/client.order"
      python3 "$layout/layout.py" order "$client" "$profile" "$order"
      # Rust emits some identical COMDATs in several objects. LLD warns about the
      # discarded copies even when the surviving function was placed correctly.
      cargo rustc --frozen --release -p ide-gpui --bin openidea-gpui -- \
        -C link-arg=-Wl,-z,pack-relative-relocs \
        -C link-arg="-Wl,--symbol-ordering-file=$order,--no-warn-symbol-ordering"
      python3 "$layout/layout.py" verify "$client" "$profile" "$order"
    fi
    ;;
  *) echo "Expected KARYOFORGE_LAYOUT=auto or off" >&2; exit 1 ;;
esac
cargo build --frozen --release -p ide-host --bin openidea-server
bash packaging/karyoforge/package-linux.sh
