#!/bin/bash
# Called by build-linux.sh, which sets OPENIDEA_BUILD to the revision of a release.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
build="${CARGO_TARGET_DIR:-$root/target}/release"
dest="${KARYOFORGE_OUTPUT:-$root/dist}"
revision="${OPENIDEA_BUILD:-dev}"
version="$(awk -F'"' '/^version *=/{print $2; exit}' crates/ide-gpui/Cargo.toml)"
test -n "$version"
# The client knows what it was compiled from. Tests replace it in the same target folder.
if [ "$("$build/openidea-gpui" --version | tail -n 1)" != "Build #$revision" ]; then
  echo "The client in the target folder was not built from revision $revision" >&2
  exit 1
fi
label="$version"
[ "$revision" != dev ] || label="$version-dev"
mkdir -p "$dest"
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
name="karyoforge-gpui"
dir="$stage/$name"
mkdir -p "$dir"
install -s -m 755 "$build/openidea-gpui" "$dir/$name"
install -s -m 755 "$build/openidea-server" "$dir/openidea-server"
cc -std=c17 -O2 -Wall -Wextra -Werror -s packaging/karyoforge/compact.c -o "$dir/karyoforge-compact"
install -m 644 LICENSE NOTICE THIRD_PARTY_LICENSES.md packaging/karyoforge/python-jedi.toml "$dir/"
printf '%s\n' "KaryoForge GPUI $label" "Revision $revision" 'Derived from Pecnikas/openidea-gpui 8f7e1abf9ed1841d78830b057bb12883dc19d7ef' 'Modified for separate profiles, product identity, Python analysis, run imports, on-demand plugin timers, X11 frame scheduling, CPU rendering and an optional compact launcher.' > "$dir/BUILD.txt"
file="$name-$label-linux-$(uname -m).tar.gz"
# No account of the packaging host in the archive.
tar -C "$stage" --sort=name --owner=0 --group=0 --numeric-owner -czf "$dest/$file" "$name"
(cd "$dest" && sha256sum "$file" | tee "$file.sha256")
