#!/bin/bash
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
build="${CARGO_TARGET_DIR:-$root/target}/release"
dest="${KARYOFORGE_OUTPUT:-$root/dist}"
mkdir -p "$dest"
stage="$(mktemp -d)"
name="karyoforge-gpui"
dir="$stage/$name"
mkdir -p "$dir"
install -s -m 755 "$build/openidea-gpui" "$dir/$name"
install -s -m 755 "$build/openidea-server" "$dir/openidea-server"
cc -std=c17 -O2 -Wall -Wextra -Werror -s packaging/karyoforge/compact.c -o "$dir/karyoforge-compact"
install -m 644 LICENSE NOTICE THIRD_PARTY_LICENSES.md packaging/karyoforge/python-jedi.toml "$dir/"
printf '%s\n' 'KaryoForge GPUI experimental edition' 'Derived from Pecnikas/openidea-gpui 8f7e1abf9ed1841d78830b057bb12883dc19d7ef' 'Modified for separate profiles, product identity, Python analysis, run imports, on-demand plugin timers, X11 frame scheduling, CPU rendering and an optional compact launcher.' > "$dir/BUILD.txt"
file="$name-pilot-linux-$(uname -m).tar.gz"
tar -C "$stage" -czf "$dest/$file" "$name"
(cd "$dest" && sha256sum "$file" | tee "$file.sha256")
