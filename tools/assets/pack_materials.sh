#!/usr/bin/env bash
# Lays out the vox-textures pack folder from the built materials (or the test fixture) and writes its
# unsigned manifest with vox-pack. It never signs: the owner signs the manifest with the official key.
#
# Usage: tools/assets/pack_materials.sh [--fixture] [--publisher <hex>] [--version <n>]
#   --fixture     read crates/vox-world/testdata/materials (three test materials), not build/materials
#   --publisher   the publisher's public key, 64 lower-case hex digits. Default: all zeros, a placeholder
#                 for dry runs; the owner passes the official key's public half.
#   --version     the pack's version, a whole number (default 1)
#
# Writes build/packs/vox-textures/ (recreated each run) and build/packs/vox-textures.manifest.
# Steps: build_materials.py pack (or the fixture) makes build/materials/packs/<blake3>.ktx2 and packs.json;
# each array becomes textures/<map>.<px>.<format>.ktx2 (the path rule in docs/design/resource-packs.md, section 8).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

PACKS_ROOT="$ROOT/build/packs"
OUT="$PACKS_ROOT/vox-textures"
MANIFEST="$PACKS_ROOT/vox-textures.manifest"
PLACEHOLDER_PUBLISHER="0000000000000000000000000000000000000000000000000000000000000000"

die() {
  echo "error: $*" >&2
  exit 1
}

fixture=0
publisher="$PLACEHOLDER_PUBLISHER"
version=1
while [[ $# -gt 0 ]]; do
  case "$1" in
    --fixture)
      fixture=1
      shift
      ;;
    --publisher)
      [[ $# -ge 2 ]] || die "--publisher needs a value"
      publisher="$2"
      shift 2
      ;;
    --version)
      [[ $# -ge 2 ]] || die "--version needs a value"
      version="$2"
      shift 2
      ;;
    -h | --help)
      sed -n '2,13p' "$0"
      exit 0
      ;;
    *)
      echo "error: unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

if [[ $fixture -eq 1 ]]; then
  SRC="$ROOT/crates/vox-world/testdata/materials"
  MATERIALS_JSON="$SRC/materials.json"
  CREDITS="$SRC/CREDITS.md"
else
  SRC="$ROOT/build/materials"
  MATERIALS_JSON="$ROOT/data/materials.json"
  CREDITS="$ROOT/assets/blocks/materials/CREDITS.md"
fi
PACKS_SRC="$SRC/packs"

[[ -f "$PACKS_SRC/packs.json" ]] || die "no $PACKS_SRC/packs.json (run: python3 tools/assets/build_materials.py pack, or use --fixture)"
[[ -f "$MATERIALS_JSON" ]] || die "no $MATERIALS_JSON (run: python3 tools/assets/build_materials.py index)"

# Refuse to remove anything but the one folder this script owns.
case "$OUT" in
  "$PACKS_ROOT"/?*) ;;
  *) die "refusing to remove $OUT: it is not under $PACKS_ROOT/" ;;
esac
if [[ -e "$OUT" ]]; then
  rm -r -- "$OUT"
fi
rm -f -- "$MANIFEST"
mkdir -p -- "$OUT/textures"

# packs.json lists one row per array: its hash, map, size and format. Check each field before it
# becomes part of a file name.
rows="$(python3 - "$PACKS_SRC/packs.json" <<'PY'
import json
import re
import sys

with open(sys.argv[1], encoding="utf-8") as f:
    manifest = json.load(f)
for p in manifest["packs"]:
    digest, kind, size, fmt = p["blake3"], p["map"], int(p["size"]), p["format"]
    if not re.fullmatch(r"[0-9a-f]{64}", digest):
        raise SystemExit(f"bad blake3 in packs.json: {digest!r}")
    if kind not in ("colour", "normal", "data"):
        raise SystemExit(f"bad map in packs.json: {kind!r}")
    if not re.fullmatch(r"[a-z0-9]+", fmt):
        raise SystemExit(f"bad format in packs.json: {fmt!r}")
    print("\t".join([digest, kind, str(size), fmt]))
PY
)"

count=0
while IFS=$'\t' read -r digest kind size fmt; do
  [[ -n "$digest" ]] || continue
  src="$PACKS_SRC/$digest.ktx2"
  [[ -f "$src" ]] || die "packs.json names $src, which is missing"
  cp -- "$src" "$OUT/textures/$kind.$size.$fmt.ktx2"
  count=$((count + 1))
done <<< "$rows"
[[ $count -gt 0 ]] || die "packs.json lists no packs"
echo "textures: $count arrays in $OUT/textures/"

cp -- "$MATERIALS_JSON" "$OUT/materials.json"
if [[ -f "$CREDITS" ]]; then
  # pack paths are lower case (resource-packs.md section 2)
  cp -- "$CREDITS" "$OUT/credits.md"
else
  echo "note: no CREDITS.md at $CREDITS; the pack has none" >&2
fi

if [[ "$publisher" == "$PLACEHOLDER_PUBLISHER" ]]; then
  echo "WARNING: --publisher not given. The manifest names the all-zero placeholder key." >&2
  echo "WARNING: This is a dry-run manifest. The owner must rebuild it with the official key's public half." >&2
fi

cargo run -q -p vox-pack -- build "$OUT" --name vox-textures --version "$version" --publisher "$publisher" --out "$MANIFEST"
cargo run -q -p vox-pack -- verify --unsigned "$MANIFEST" "$OUT"
echo "unsigned manifest: $MANIFEST (not signed)"
