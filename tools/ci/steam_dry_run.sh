#!/usr/bin/env bash
# The Steam upload's dry run, with no Steam: what the docs job of .github/workflows/ci.yml runs,
# and what to run by hand before the first upload (deploy/steam/README.md, the first upload
# checklist).
#
#   1. deploy/steam/upload.sh --dry-run prints the build script for three fake depots (windows,
#      linux, macos) and must list each depot id, with its folder, and exit 0.
#   2. deploy/steam/stage.sh stages a fake client binary with the repository's assets and data
#      into a temporary folder, which must then hold data/blocks.json.
#
# Uploads nothing: no steamcmd and no login. Needs bash, mktemp, and GNU coreutils (cp --parents
# and realpath, as stage.sh uses them).
set -euo pipefail
cd "$(dirname "$0")/../.."

fail() { echo "steam_dry_run: $*" >&2; exit 1; }

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# 1. the build script for three depots, one file in each
for name in windows linux macos; do
  mkdir -p "$tmp/depots/$name"
  echo "fake $name build" > "$tmp/depots/$name/vox-client"
done
script=$(deploy/steam/upload.sh --app 1 --branch beta --desc ci --root "$tmp/depots" \
  --depot 2=windows --depot 3=linux --depot 4=macos --dry-run) || fail "upload.sh --dry-run exited with an error"
for id in 2 3 4; do
  grep -qE "^ *\"$id\"\$" <<<"$script" || fail "the build script does not list depot $id"
done
for name in windows linux macos; do
  grep -qF "\"$name/*\"" <<<"$script" || fail "the build script does not map the $name folder"
done
# the upload sets only the test branch live; promoting to default is done by hand (the README)
grep -qF '"SetLive" "beta"' <<<"$script" || fail "the build script does not set the beta branch live"
if grep -qF '"SetLive" "default"' <<<"$script"; then
  fail "the build script sets the default branch live"
fi
echo "upload.sh --dry-run: the build script lists depots 2, 3 and 4"

# 2. the staged client: the repository's data and assets, and a stand-in binary
printf 'fake vox-client\n' > "$tmp/vox-client"
stage="$tmp/stage"
deploy/steam/stage.sh "$tmp/vox-client" "$stage" || fail "stage.sh failed"
[ -f "$stage/data/blocks.json" ] || fail "the staged tree has no data/blocks.json"
[ -f "$stage/vox-client" ] || fail "the staged tree has no vox-client"
echo "stage.sh: staged data/blocks.json and vox-client"

echo "steam_dry_run: ok"
