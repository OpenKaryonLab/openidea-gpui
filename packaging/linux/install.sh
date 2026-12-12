#!/bin/sh
# Installs OpenIDEA GPUI and its server to ~/.local/bin, the menu entry and the icon
# under ~/.local/share (or $XDG_DATA_HOME). Run it from the unpacked folder; PREFIX overrides ~/.local.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
id=io.github.pecnikas.openidea-gpui
if [ -n "${PREFIX:-}" ]; then
  prefix="$PREFIX" share="$PREFIX/share"
else
  prefix="$HOME/.local" share="${XDG_DATA_HOME:-$HOME/.local/share}"
fi
for bin in openidea-gpui openidea-server; do
  [ -f "$here/$bin" ] || { echo "incomplete package: missing $here/$bin" >&2; exit 1; }
done
mkdir -p "$prefix/bin"
install -m755 "$here/openidea-gpui" "$here/openidea-server" "$prefix/bin/"
install -Dm644 "$here/$id.png" "$share/icons/hicolor/512x512/apps/$id.png"
mkdir -p "$share/applications"
exec_path=$(printf '%s' "$prefix/bin/openidea-gpui" | sed 's/["`$\\]/\\&/g; s/%/%%/g')
tmp="$share/applications/.$id.desktop.$$"
EXEC="Exec=\"$exec_path\"" awk '/^Exec=openidea-gpui/ { $0 = ENVIRON["EXEC"] substr($0, 19) } { print }' "$here/$id.desktop" > "$tmp"
mv -f "$tmp" "$share/applications/$id.desktop"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$share/applications" || true
echo "installed openidea-gpui and openidea-server in $prefix/bin"
