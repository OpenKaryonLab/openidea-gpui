#!/bin/bash
# Usage: packaging/linux/package.sh   (VERSION=x.y.z overrides the ide-gpui crate version)
# Writes dist/OpenIDEA-GPUI-<version>-linux-<arch>.tar.gz and its .sha256 from the release binaries.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
dist="$root/dist"
release="${CARGO_TARGET_DIR:-$root/target}/release"
for bin in openidea-gpui openidea-server; do
  if [ ! -f "$release/$bin" ] || [ ! -x "$release/$bin" ]; then
    echo "missing executable $release/$bin; run: cargo build --release -p ide-gpui -p ide-host --bin openidea-gpui --bin openidea-server" >&2
    exit 1
  fi
done

version="${VERSION:-$(awk '/^version *=/{gsub(/[" ]/,"",$3);print $3;exit}' "$root/crates/ide-gpui/Cargo.toml")}"
[ -n "$version" ] || { echo "cannot read version from $root/crates/ide-gpui/Cargo.toml" >&2; exit 1; }
id=io.github.pecnikas.openidea-gpui
name="OpenIDEA-GPUI-$version-linux-$(uname -m)"

mkdir -p "$dist"
stage="$(mktemp -d "$dist/.package.XXXXXXXX")"
trap 'rm -rf "$stage"' EXIT
dir="$stage/openidea-gpui-$version"
mkdir -p "$dir"
install -m755 "$release/openidea-gpui" "$release/openidea-server" "$dir/"
install -m755 "$here/install.sh" "$dir/install.sh"
install -m644 "$here/$id.desktop" "$dir/$id.desktop"
install -m644 "$here/$id.png" "$dir/$id.png"
for f in LICENSE NOTICE THIRD_PARTY_LICENSES.md; do cp "$root/$f" "$dir/$f"; done

tar -C "$stage" -czf "$stage/$name.tar.gz" "openidea-gpui-$version"
(cd "$stage" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
mv -f "$stage/$name.tar.gz" "$stage/$name.tar.gz.sha256" "$dist/"
echo "built $dist/$name.tar.gz"
