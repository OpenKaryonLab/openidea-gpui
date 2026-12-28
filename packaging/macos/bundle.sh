#!/bin/bash
# Usage: packaging/macos/bundle.sh [--dmg]   (VERSION=x.y.z overrides the ide-gpui crate version)
#
# Signing: ad-hoc by default. With DEVELOPER_ID set to a "Developer ID Application: Name (TEAMID)" identity in
# the keychain, the app (and the .dmg) are signed with it and the hardened runtime. With NOTARY_PROFILE also set
# to a notarytool keychain profile (xcrun notarytool store-credentials <profile> ...), the app and the .dmg are
# notarized and the tickets stapled.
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

# ide-gpui has its own version in its Cargo.toml
version="${VERSION:-$(awk '/^version *=/{gsub(/[" ]/,"",$3);print $3;exit}' "$root/crates/ide-gpui/Cargo.toml")}"
[ -n "$version" ] || { echo "cannot read version from $root/crates/ide-gpui/Cargo.toml" >&2; exit 1; }

# Keep the previous package intact until its replacement has passed signing and verification.
mkdir -p "$dist"
scratch="$(mktemp -d "$dist/.bundle.XXXXXXXX")"
trap 'rm -rf "$scratch"' EXIT
app="$scratch/KaryoForge.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m755 "$release/openidea-gpui" "$app/Contents/MacOS/karyoforge"
install -m755 "$release/openidea-server" "$app/Contents/MacOS/"
bash "$here/make-icon.sh" "$app/Contents/Resources/AppIcon.icns"
for f in LICENSE NOTICE THIRD_PARTY_LICENSES.md; do cp "$root/$f" "$app/Contents/Resources/$f"; done
sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"
developer_id="${DEVELOPER_ID:-}"
notary="${NOTARY_PROFILE:-}"
[ -z "$notary" ] || [ -n "$developer_id" ] || { echo "NOTARY_PROFILE needs DEVELOPER_ID" >&2; exit 1; }

# notarize <file>: submits and waits; prints the log of a rejected submission.
notarize() {
  local out id
  local auth=(--keychain-profile "$notary")
  if [ -n "${NOTARY_KEYCHAIN:-}" ]; then auth+=(--keychain "$NOTARY_KEYCHAIN"); fi
  out="$(xcrun notarytool submit "$1" "${auth[@]}" --wait --output-format json)" || true
  id="$(printf '%s' "$out" | plutil -extract id raw -o - - 2>/dev/null || true)"
  if ! printf '%s' "$out" | grep -q '"status" *: *"Accepted"'; then
    echo "notarization of $1 failed: $out" >&2
    [ -z "$id" ] || xcrun notarytool log "$id" "${auth[@]}" >&2 || true
    exit 1
  fi
}

# Both executables host Wasm plugins. Sign nested code before sealing the bundle.
sign=(--sign -)
if [ -n "$developer_id" ]; then
  sign=(--options runtime --timestamp --entitlements "$here/entitlements.plist" --sign "$developer_id")
fi
codesign --force "${sign[@]}" "$app/Contents/MacOS/openidea-server"
codesign --force "${sign[@]}" "$app/Contents/MacOS/karyoforge"
codesign --force "${sign[@]}" "$app"
codesign --verify --strict "$app/Contents/MacOS/openidea-server"
codesign --verify --deep --strict "$app"
if [ -n "$notary" ]; then
  zip="$scratch/app.zip"
  ditto -c -k --keepParent "$app" "$zip"
  notarize "$zip"
  xcrun stapler staple "$app"
  xcrun stapler validate "$app"
  spctl --assess --type execute --verbose "$app"
fi

if [ "${1:-}" = "--dmg" ]; then
  name="KaryoForge-$version-macos-$(uname -m).dmg"
  dmg="$scratch/$name"
  stage="$scratch/image"
  mkdir "$stage"
  cp -R "$app" "$stage/"
  for f in LICENSE NOTICE THIRD_PARTY_LICENSES.md; do cp "$root/$f" "$stage/$f"; done
  ln -s /Applications "$stage/Applications"
  hdiutil create -volname "KaryoForge" -srcfolder "$stage" -format UDZO -ov "$dmg" >/dev/null
  if [ -n "$developer_id" ]; then
    codesign --force --timestamp --sign "$developer_id" "$dmg"
  fi
  if [ -n "$notary" ]; then
    notarize "$dmg"
    xcrun stapler staple "$dmg"
    xcrun stapler validate "$dmg"
    spctl --assess --type open --context context:primary-signature --verbose "$dmg"
  fi
  (cd "$scratch" && shasum -a 256 "$name" > "$name.sha256")
  mv -f "$dmg" "$dmg.sha256" "$dist/"
  echo "built $dist/$name"
fi
rm -rf "$dist/KaryoForge.app"
mv "$app" "$dist/"
echo "built $dist/KaryoForge.app ($version)"
