#!/bin/bash
# Used only on a release tag, with signing explicitly enabled. Never fall back to ad hoc signing.
set -euo pipefail
: "${APPLE_CERT_P12:?missing Developer ID certificate}" "${APPLE_CERT_PASSWORD:?missing certificate password}"
: "${APPLE_ID:?missing Apple ID}" "${APPLE_APP_PASSWORD:?missing app password}" "${APPLE_TEAM_ID:?missing team ID}"
[[ "$APPLE_TEAM_ID" =~ ^[A-Z0-9]{10}$ ]] || { echo "::error::invalid Apple team ID"; exit 1; }

umask 077
work=$(mktemp -d)
keychain="$work/signing.keychain-db"
password=$(openssl rand -hex 32)
previous=()
while IFS= read -r path; do
  [ -z "$path" ] || previous+=("$path")
done < <(security list-keychains -d user | sed -E 's/^[[:space:]]*"//; s/"$//')
[ "${#previous[@]}" -gt 0 ] || { rmdir "$work"; echo "::error::no previous keychains"; exit 1; }
cleanup() {
  security list-keychains -d user -s "${previous[@]}" || true
  security delete-keychain "$keychain" || true
  rm -rf "$work"
}
trap cleanup EXIT
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 7200 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security list-keychains -d user -s "$keychain" "${previous[@]}"
printf '%s' "$APPLE_CERT_P12" | base64 -D > "$work/signing.p12"
security import "$work/signing.p12" -k "$keychain" -P "$APPLE_CERT_PASSWORD" -T /usr/bin/codesign
rm -f "$work/signing.p12"
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
identity=$(security find-identity -v -p codesigning "$keychain" |
  awk -F'"' -v team="($APPLE_TEAM_ID)" '$2 ~ /^Developer ID Application: / && index($2, team) {print $2}')
[[ -n "$identity" && "$identity" != *$'\n'* ]] || { echo "::error::expected one Developer ID Application identity"; exit 1; }
xcrun notarytool store-credentials karyoforge-release --keychain "$keychain" \
  --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "$APPLE_APP_PASSWORD"
unset APPLE_CERT_P12 APPLE_CERT_PASSWORD APPLE_ID APPLE_TEAM_ID APPLE_APP_PASSWORD
umask 022
DEVELOPER_ID="$identity" NOTARY_PROFILE=karyoforge-release NOTARY_KEYCHAIN="$keychain" packaging/macos/bundle.sh --dmg
