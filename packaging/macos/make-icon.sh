#!/bin/bash
# Render the desktop SVG into the bundle at packaging time.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
swiftc -O "$here/render-svg.swift" -o "$tmp/render"
icon="$here/../../crates/ide-gpui/branding/karyoforge.svg"
set=$tmp/AppIcon.iconset
mkdir "$set"
for s in 16 32 128 256 512; do
  "$tmp/render" "$icon" "$set/icon_${s}x${s}.png" "$s"
  "$tmp/render" "$icon" "$set/icon_${s}x${s}@2x.png" "$((s * 2))"
done
iconutil -c icns "$set" -o "$1"
