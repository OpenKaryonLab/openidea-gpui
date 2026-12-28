#!/bin/sh
# Install this bundle alongside other IDEs. PREFIX overrides ~/.local.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
id=org.openkaryon.karyoforge-gpui
if [ -n "${PREFIX:-}" ]; then
  prefix="$PREFIX" share="$PREFIX/share"
else
  prefix="$HOME/.local" share="${XDG_DATA_HOME:-$HOME/.local/share}"
fi
case "$prefix" in /*) ;; *) echo "PREFIX must be absolute" >&2; exit 1 ;; esac
app="$prefix/lib/karyoforge"
files="karyoforge openidea-server karyoforge-compact"
notices="BUILD.txt LICENSE NOTICE THIRD_PARTY_LICENSES.md python-jedi.toml"
for item in $files $notices "$id.svg" "$id.png" "$id.desktop"; do
  [ -f "$here/$item" ] || { echo "Missing $item" >&2; exit 1; }
done
mkdir -p "$prefix/bin" "$app" "$share/applications"
for item in $files; do
  install -m755 "$here/$item" "$app/$item"
done
for item in $notices; do
  install -m644 "$here/$item" "$app/$item"
done
for name in karyoforge karyoforge-gpui; do
  ln -sfnT ../lib/karyoforge/karyoforge "$prefix/bin/$name"
done
ln -sfnT ../lib/karyoforge/karyoforge-compact "$prefix/bin/karyoforge-compact"
install -Dm644 "$here/$id.svg" "$share/icons/hicolor/scalable/apps/$id.svg"
install -Dm644 "$here/$id.png" "$share/icons/hicolor/128x128/apps/$id.png"
exec_path=$(printf '%s' "$prefix/bin/karyoforge" | sed 's/["`$\\]/\\&/g; s/\\/\\\\/g; s/%/%%/g')
tmp=$(mktemp "$share/applications/.$id.XXXXXX")
trap 'rm -f "$tmp"' EXIT
EXEC="Exec=\"$exec_path\" %F" awk '/^Exec=/ { $0 = ENVIRON["EXEC"] } { print }' "$here/$id.desktop" > "$tmp"
chmod 644 "$tmp"
mv -f "$tmp" "$share/applications/$id.desktop"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$share/applications" || true
echo "Installed KaryoForge in $app"
