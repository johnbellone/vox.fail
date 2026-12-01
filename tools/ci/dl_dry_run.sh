#!/usr/bin/env bash
# The launcher downloads' dry run, with no bucket: what the docs job of .github/workflows/ci.yml
# runs, and what to run by hand to try tools/release/dl_publish.py before the first real publish.
#
# It makes a dry-run release key, stages three fake platform folders (linux, windows, macos),
# and publishes two versions into a folder (dir:, not R2): v0.0.1 (stable and beta), then
# v0.0.2-rc1 (beta only), which shares one unchanged file with the first. Then it checks the
# index (both versions, the channels), vox-dist verify, that the shared file is one object, and
# that every object is named by the SHA-256 of its bytes. Uploads nothing.
#
# Needs bash, python3, cargo (to build vox-dist), GNU sed and awk.
set -euo pipefail
cd "$(dirname "$0")/../.."

fail() { echo "dl_dry_run: $*" >&2; exit 1; }

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

cargo build -q -p vox-dist
vox=target/debug/vox-dist
echo "vox-dist: built"

# the dry-run key. Its seed goes into VOX_RELEASE_KEY and is never printed.
keys=$("$vox" keygen) || fail "vox-dist keygen failed"
seed=$(awk '$1 == "seed" { print $2 }' <<<"$keys")
public=$(awk '$1 == "public" { print $2 }' <<<"$keys")
[[ "$seed" =~ ^[0-9a-f]{64}$ && "$public" =~ ^[0-9a-f]{64}$ ]] || fail "keygen printed no seed and public key"
export VOX_RELEASE_KEY="$seed"
echo "keygen: a dry-run key (the seed is not printed)"

# the protocol the launcher's index names: the same number the wire code uses
protocol=$(sed -n 's/^pub const PROTOCOL: u32 = \([0-9]*\);.*/\1/p' crates/vox-core/src/wire.rs)
[[ "$protocol" =~ ^[0-9]+$ ]] || fail "crates/vox-core/src/wire.rs has no PROTOCOL number"

# fake platform folders. data/blocks.json is the same in every folder and both versions (the
# shared file); the programs differ by version.
stage() {  # stage <folder> <version>
  local dir=$1 version=$2
  mkdir -p "$dir/linux/data" "$dir/windows/data" "$dir/macos/Vox.app/Contents/MacOS" "$dir/macos/data"
  printf '{}\n' | tee "$dir/linux/data/blocks.json" "$dir/windows/data/blocks.json" "$dir/macos/data/blocks.json" >/dev/null
  echo "fake linux client $version" > "$dir/linux/vox-client"
  echo "fake windows client $version" > "$dir/windows/vox-client.exe"
  echo "fake macos client $version" > "$dir/macos/Vox.app/Contents/MacOS/vox-client"
}

dl="$tmp/dl"
publish() {  # publish <tag> <folder>
  python3 tools/release/dl_publish.py --tag "$1" --protocol "$protocol" --dest "dir:$dl" \
    --vox-dist "$vox" --key "$public" \
    --platform "linux-x64=$2/linux:vox-client" \
    --platform "windows-x64=$2/windows:vox-client.exe" \
    --platform "macos-universal=$2/macos:Vox.app/Contents/MacOS/vox-client"
}

stage "$tmp/stage-1" v0.0.1
publish v0.0.1 "$tmp/stage-1" || fail "dl_publish.py failed for v0.0.1"

stage "$tmp/stage-2" v0.0.2-rc1
publish v0.0.2-rc1 "$tmp/stage-2" > "$tmp/second.log" || { cat "$tmp/second.log" >&2; fail "dl_publish.py failed for v0.0.2-rc1"; }
cat "$tmp/second.log"
grep -qF "already there" "$tmp/second.log" || fail "the second publish sent the shared file again"
echo "publish: two versions published; the shared file was not sent twice"

# the index: signed, and checked with the public key
"$vox" verify "$dl/index.json" "$dl/index.json.sig" --key "$public" || fail "vox-dist verify failed"

python3 - "$dl" <<'PY' || fail "the index or the objects are not as expected"
import hashlib, json, pathlib, sys

root = pathlib.Path(sys.argv[1])
index = json.loads((root / "index.json").read_text())
ids = sorted(v["id"] for v in index["versions"])
assert ids == ["v0.0.1", "v0.0.2-rc1"], ids
assert index["channels"] == {"stable": "v0.0.1", "beta": "v0.0.2-rc1"}, index["channels"]
print("index: versions", ", ".join(ids), "| stable v0.0.1, beta v0.0.2-rc1")

# every file the manifests name, and the objects on disk: the same set, each named by its hash
entries = []
for manifest in sorted((root / "v").glob("*/*.json")):
    entries += json.loads(manifest.read_text())["files"]
named = {f["sha256"] for f in entries}
objects = sorted(p.name for p in (root / "o").iterdir())
assert objects == sorted(named), "the objects are not the files the manifests name"
for name in objects:
    assert hashlib.sha256((root / "o" / name).read_bytes()).hexdigest() == name, name

# the shared file: six entries (two versions, three platforms), one object
blocks = hashlib.sha256(b"{}\n").hexdigest()
uses = sum(1 for f in entries if f["sha256"] == blocks)
assert uses == 6, uses
assert objects.count(blocks) == 1
print(f"objects: {len(objects)}, named by sha256; the shared data/blocks.json is one object used {uses} times")
PY

echo "dl_dry_run: ok"
