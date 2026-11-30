#!/usr/bin/env bash
# Makes Vox.app for the Steam macOS depot from a staged depot folder (deploy/steam/stage.sh run on
# a universal binary), and signs and notarises it when the Apple secrets are set.
#
# Usage: deploy/steam/macos/make-app.sh <version> <depot folder>
#   e.g. deploy/steam/stage.sh target/universal/vox-client steam/macos
#        deploy/steam/macos/make-app.sh v0.2.0 steam/macos
#
# The folder holds vox-client, assets/ and data/ (stage.sh). After this it holds:
#
#   Vox.app/Contents/MacOS/vox-client   the program. find_root looks at the folders up to four
#                                       levels above it: MacOS, Contents, Vox.app, then this
#                                       folder, which is where assets/ and data/ must be.
#   Vox.app/Contents/Info.plist
#   assets/  data/                      beside Vox.app, not inside it
#
# assets/ and data/ sit outside the bundle on purpose: find_root does not look in Contents/Resources,
# and files outside the bundle are not part of its signature.
#
# Signing and notarising run only when all five secrets are set (in the environment): MACOS_CERT_P12
# (a Developer ID Application certificate with its key, as a .p12 in base64), MACOS_CERT_PASSWORD,
# APPLE_ID, APPLE_TEAM_ID and APPLE_APP_PASSWORD (an app-specific password for APPLE_ID). Without
# them the app is left unsigned and this says so. The hardened runtime is used for signing, with
# deploy/steam/macos/entitlements.plist (the microphone). The certificate goes into a temporary
# keychain that is deleted on exit.
#
# Needs macOS (lipo, codesign, security, xcrun, ditto) for the signing and the universal check.
# The layout part runs anywhere, which is how the layout was checked on Linux.
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "usage: $0 <version> <depot folder>" >&2
  exit 2
fi
version="$1"
depot="$2"

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
fail() { echo "make-app: $*" >&2; exit 1; }

[ -d "$depot" ] || fail "no depot folder at $depot"
depot="$(cd "$depot" && pwd)"
[ -f "$depot/vox-client" ] || fail "no vox-client in $depot (run stage.sh first)"
[ -f "$depot/data/blocks.json" ] || fail "no data/blocks.json in $depot"
[ -d "$depot/assets/shaders" ] || fail "no assets/shaders in $depot"
[ ! -e "$depot/Vox.app" ] || fail "$depot/Vox.app already exists; stage into a fresh folder"

# The bundle version must be numeric x.y.z, so a tag's v prefix is dropped and a branch name
# becomes 0.0.0 (with a warning), as the Windows and Linux builds take their version from the tag.
if [[ "$version" =~ ^v?([0-9]+\.[0-9]+\.[0-9]+)$ ]]; then
  bundle_version="${BASH_REMATCH[1]}"
else
  echo "make-app: warning: version '$version' is not x.y.z; the bundle version is 0.0.0" >&2
  bundle_version="0.0.0"
fi

# Both Macs: the binary must hold arm64 and x86_64. lipo exists only on macOS.
if command -v lipo >/dev/null 2>&1; then
  archs=" $(lipo -archs "$depot/vox-client") "
  for a in arm64 x86_64; do
    case "$archs" in *" $a "*) ;; *) fail "vox-client lacks the $a architecture (lipo -archs: $archs)" ;; esac
  done
  echo "make-app: universal binary:$archs"
else
  echo "make-app: lipo not found, so the universal check is skipped (this is not macOS)" >&2
fi

app="$depot/Vox.app"
mkdir -p "$app/Contents/MacOS"
mv "$depot/vox-client" "$app/Contents/MacOS/vox-client"
chmod +x "$app/Contents/MacOS/vox-client"
sed "s/@VERSION@/$bundle_version/g" "$here/Info.plist" > "$app/Contents/Info.plist"

# Signing and notarising: all five secrets, or neither. The keychain and the temporary files are
# cleaned up on exit, however this ends.
kc="" tmp=""
cleanup() {
  if [ -n "$kc" ]; then security delete-keychain "$kc" >/dev/null 2>&1 || true; fi
  if [ -n "$tmp" ]; then rm -rf "$tmp"; fi
}
trap cleanup EXIT

missing=""
for v in MACOS_CERT_P12 MACOS_CERT_PASSWORD APPLE_ID APPLE_TEAM_ID APPLE_APP_PASSWORD; do
  [ -n "${!v:-}" ] || missing="$missing $v"
done

if [ -n "$missing" ]; then
  echo "make-app: not signed or notarised: these secrets are not set:$missing"
  echo "make-app: the app is unsigned, so Gatekeeper may refuse to open it on a Mac"
else
  tmp="$(mktemp -d)"
  kc="$tmp/build.keychain-db"
  kc_pass="$(openssl rand -hex 16)"
  security create-keychain -p "$kc_pass" "$kc"
  security set-keychain-settings -lut 21600 "$kc"
  security unlock-keychain -p "$kc_pass" "$kc"
  printf '%s' "$MACOS_CERT_P12" | base64 --decode > "$tmp/cert.p12"
  security import "$tmp/cert.p12" -k "$kc" -P "$MACOS_CERT_PASSWORD" -T /usr/bin/codesign -T /usr/bin/security >/dev/null
  rm -f "$tmp/cert.p12"
  # lets codesign use the key without a prompt
  security set-key-partition-list -S apple-tool:,apple: -s -k "$kc_pass" "$kc" >/dev/null
  # the temporary keychain must be searched too, beside the ones already there
  security list-keychains -d user -s "$kc" $(security list-keychains -d user | tr -d '"')

  identity="$(security find-identity -v -p codesigning "$kc" | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | sed -n '1p')"
  [ -n "$identity" ] || fail "the certificate has no 'Developer ID Application' identity"
  echo "make-app: signing with: $identity"
  codesign --force --options runtime --timestamp --entitlements "$here/entitlements.plist" --sign "$identity" "$app"
  codesign --verify --strict --verbose=2 "$app"

  # Notarisation takes the zip of the app; the stapled ticket then goes into the app itself, so the
  # depot works offline. The profile keeps the password in the temporary keychain, not in a file.
  xcrun notarytool store-credentials vox-notary --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" \
    --password "$APPLE_APP_PASSWORD" --keychain "$kc" >/dev/null
  ditto -c -k --keepParent "$app" "$tmp/Vox.zip"
  if ! out="$(xcrun notarytool submit "$tmp/Vox.zip" --keychain-profile vox-notary --keychain "$kc" --wait 2>&1)"; then
    echo "$out" >&2
    fail "notarisation failed"
  fi
  echo "$out"
  # --wait can exit 0 for a rejected submission, so the status is read too
  grep -q 'status: Accepted' <<<"$out" || fail "Apple did not accept the app (see the log above)"
  xcrun stapler staple "$app"
  xcrun stapler validate "$app"
  echo "make-app: signed and notarised"
fi

echo "make-app: $app ($bundle_version)"
ls -la "$depot"
