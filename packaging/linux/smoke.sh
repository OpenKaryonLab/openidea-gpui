#!/bin/bash
set -euo pipefail
archive=$(realpath "$1")
(cd "$(dirname "$archive")" && sha256sum -c "$(basename "$archive").sha256")
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
tar -xzf "$archive" -C "$stage"
export PREFIX="$stage/IDE test 100%"
id=org.openkaryon.karyoforge-gpui
mkdir -p "$PREFIX/bin"
for other in openidea-server openidea-gpui; do echo original > "$PREFIX/bin/$other"; done
for round in 1 2; do
  "$stage"/KaryoForge-*/install.sh
  for other in openidea-server openidea-gpui; do grep -qx original "$PREFIX/bin/$other"; done
  for name in karyoforge karyoforge-gpui karyoforge-compact; do
    "$PREFIX/bin/$name" --version | grep -Fx "Build #$OPENIDEA_BUILD"
  done
  "$PREFIX/lib/karyoforge/openidea-server" --version
  entry="$PREFIX/share/applications/$id.desktop"
  grep -Fx "StartupWMClass=$id" "$entry"
  grep -Fx "Exec=\"$stage/IDE test 100%%/bin/karyoforge\" %F" "$entry"
  test -s "$PREFIX/share/icons/hicolor/scalable/apps/$id.svg"
  if command -v desktop-file-validate >/dev/null; then desktop-file-validate "$entry"; fi
done
