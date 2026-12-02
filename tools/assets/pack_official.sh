#!/usr/bin/env bash
# Lays out the official vox base pack folder from the repository's assets and writes its unsigned
# manifest with vox-pack. It never signs: the owner signs the manifest with the official key.
#
# Usage: tools/assets/pack_official.sh [--dry-run] [--publisher <hex>] [--version <n>]
#   --dry-run     print the files it would copy and exit: nothing copied, nothing built
#   --publisher   the publisher's public key, 64 lower-case hex digits. Default: all zeros, a placeholder
#                 for dry runs; the owner passes the official key's public half.
#   --version     the pack's version, a whole number (default 1)
#
# Writes build/packs/vox/ (recreated each run) and build/packs/vox.manifest. The folders packed are the
# ones resource-packs.md (step R6.1) names; logical paths drop assets/ (assets/models/x.glb is models/x.glb)
# and keep data/. Files whose names break the pack path rules are listed and the script fails; nothing
# is renamed in the repository. The one exception is the two font files, which are lower-cased in the
# pack's paths (their repository names are unchanged). Markdown files are not packed (vox-pack refuses
# them), and each one is named in the output.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

PACKS_ROOT="$ROOT/build/packs"
OUT="$PACKS_ROOT/vox"
MANIFEST="$PACKS_ROOT/vox.manifest"
PLACEHOLDER_PUBLISHER="0000000000000000000000000000000000000000000000000000000000000000"

die() {
  echo "error: $*" >&2
  exit 1
}

dry_run=0
publisher="$PLACEHOLDER_PUBLISHER"
version=1
while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry-run)
      dry_run=1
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
      sed -n '2,15p' "$0"
      exit 0
      ;;
    *)
      echo "error: unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

[[ "$publisher" =~ ^[0-9a-f]{64}$ ]] || die "--publisher is 64 lower-case hex digits"
[[ "$version" =~ ^[0-9]+$ ]] || die "--version is a whole number"

# The plan: each source folder, its logical folder, whether to walk it, and whether to lower-case names.
# data/ is read one level deep (its *.json files only); the rest are walked whole.
plan="$(python3 - "$ROOT" <<'PY'
import os
import re
import sys

root = sys.argv[1]

PLAN = [
    ("data", "data", False, False),
    ("data/props", "data/props", True, False),
    ("assets/models", "models", True, False),
    ("assets/props", "props", True, False),
    ("assets/sounds", "sounds", True, False),
    ("assets/fonts", "fonts", True, True),
    ("assets/ui", "ui", True, False),
    ("assets/portraits", "portraits", True, False),
]
DEVICE = re.compile(r"(con|prn|aux|nul|com[1-9]|lpt[1-9])")


def pack_path_problem(p):
    # The rules of resource-packs.md section 2, as vox-pack's verifier states them.
    if not 1 <= len(p.encode("utf-8")) <= 128:
        return "length must be 1 to 128 bytes"
    if not re.fullmatch(r"[a-z0-9._/-]+", p):
        return "only a-z 0-9 . _ - / are allowed"
    if p.startswith("/") or p.endswith("/"):
        return "no leading or trailing /"
    for part in p.split("/"):
        if part in ("", ".", ".."):
            return "no empty, . or .. part"
        if part.endswith("."):
            return "no part may end in ."
        if DEVICE.fullmatch(part.split(".")[0]):
            return "no Windows device name"
    return None


rows = []
seen = {}
for src_dir, dst_dir, walk, lower in PLAN:
    src_root = os.path.join(root, src_dir)
    if not os.path.isdir(src_root):
        print(f"error: missing folder {src_dir}", file=sys.stderr)
        sys.exit(1)
    found = []
    if walk:
        for here, dirs, files in os.walk(src_root):
            dirs.sort()
            for name in sorted(files):
                found.append(os.path.relpath(os.path.join(here, name), src_root))
    else:
        for name in sorted(os.listdir(src_root)):
            if name.endswith(".json") and os.path.isfile(os.path.join(src_root, name)):
                found.append(name)
    for rel in found:
        src = os.path.join(src_dir, rel)
        if rel.lower().endswith(".md"):
            rows.append(("SKIP", src, "", "documentation, not packed"))
            continue
        name = rel.lower() if lower else rel
        logical = f"{dst_dir}/{name}"
        problem = pack_path_problem(logical)
        if problem is None and logical in seen:
            problem = f"same pack path as {seen[logical]}"
        if problem is not None:
            rows.append(("BAD", src, logical, problem))
            continue
        seen[logical] = src
        rows.append(("COPY", src, logical, ""))

for kind, src, logical, reason in rows:
    print("\t".join([kind, src, logical, reason]))
PY
)" || die "could not read the asset folders"

copies=()
skips=()
bads=()
while IFS=$'\t' read -r kind src dst reason; do
  case "$kind" in
    COPY) copies+=("$src"$'\t'"$dst") ;;
    SKIP) skips+=("$src") ;;
    BAD) bads+=("$src -> $dst: $reason") ;;
  esac
done <<< "$plan"

if [[ ${#bads[@]} -gt 0 ]]; then
  echo "error: ${#bads[@]} file(s) break the pack path rules. Nothing was copied and no name was changed." >&2
  printf '  %s\n' "${bads[@]}" >&2
  echo "decide per file: rename it in the repository, or leave it out of the plan." >&2
  exit 1
fi

if [[ $dry_run -eq 1 ]]; then
  for entry in "${copies[@]}"; do
    IFS=$'\t' read -r src dst <<< "$entry"
    echo "copy $src -> build/packs/vox/$dst"
  done
  for src in "${skips[@]}"; do
    echo "skip $src (documentation, not packed)"
  done
  echo "dry run: ${#copies[@]} files, ${#skips[@]} skipped; nothing copied, nothing built"
  exit 0
fi

if [[ "$publisher" == "$PLACEHOLDER_PUBLISHER" ]]; then
  echo "WARNING: --publisher not given. The manifest names the all-zero placeholder key." >&2
  echo "WARNING: This is a dry-run manifest. The owner must rebuild it with the official key's public half." >&2
fi

# Refuse to remove anything but the one folder this script owns.
case "$OUT" in
  "$PACKS_ROOT"/?*) ;;
  *) die "refusing to remove $OUT: it is not under $PACKS_ROOT/" ;;
esac
if [[ -e "$OUT" ]]; then
  rm -r -- "$OUT"
fi
rm -f -- "$MANIFEST"
mkdir -p -- "$OUT"

for entry in "${copies[@]}"; do
  IFS=$'\t' read -r src dst <<< "$entry"
  mkdir -p -- "$(dirname "$OUT/$dst")"
  cp -- "$ROOT/$src" "$OUT/$dst"
done
echo "copied: ${#copies[@]} files into $OUT/ (${#skips[@]} documentation files skipped)"

cargo run -q -p vox-pack -- build "$OUT" --name vox --version "$version" --publisher "$publisher" --out "$MANIFEST"
cargo run -q -p vox-pack -- verify --unsigned "$MANIFEST" "$OUT"
echo "unsigned manifest: $MANIFEST (not signed)"
