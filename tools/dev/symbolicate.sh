#!/usr/bin/env bash
# Names the frames of a support bundle's crash record from the symbols kept aside for its build
# (docs/design/support-bundles.md, section 7). A frame is a module (the file's name) and an offset
# (the address minus where the module was loaded, crash.rs); for a PIE ELF module that offset is
# the address in the file, so addr2line (or llvm-symbolizer) looks it up in the module's debug file.
#
#   tools/dev/symbolicate.sh --symbols <dir> [--target <name>] <bundle.zip | crash.json>
#   tools/dev/symbolicate.sh --self-test
#
# <dir> is a local copy of the vox-symbols bucket: <dir>/<commit>/<target>/<file>, the layout
# steam.yml uploads. A record's build is its commit (the record's own field) and the build's target:
# the bundle's manifest.json names it as a build triple, which is mapped to the store's folder
# (linux-x64, windows-x64 or macos-universal). --target overrides the manifest; a bare crash.json
# has no manifest, so it needs --target. Only Linux symbols are read here: <module>.debug.
# Windows PDBs and macOS .dSYM folders are kept but this script does not read them; use a
# debugger for those. A frame with no symbol file says so and the rest are still named.
#
# Frame 0 is looked up at its offset. The other frames hold return addresses, which point just past
# their call, so they are looked up one byte back (the call's own line).
#
# Prints one line per frame and exits 0; exits 1 when the input is not a crash record. A record
# with no build commit (a stale run, or a build made without one) is printed as skipped.
# --self-test compiles a small C program with debug info, builds a bundle with its frames and one
# from libc, and prints PASS when the names come out right.

set -euo pipefail

usage() {
  echo "usage: $0 --symbols <dir> [--target <name>] <bundle.zip | crash.json>" >&2
  echo "       $0 --self-test" >&2
  exit 2
}

self_test() {
  for tool in cc objcopy nm python3; do
    command -v "$tool" >/dev/null || { echo "FAIL: $tool is not on PATH"; exit 1; }
  done
  command -v addr2line >/dev/null || command -v llvm-symbolizer >/dev/null \
    || { echo "FAIL: neither addr2line nor llvm-symbolizer is on PATH"; exit 1; }

  # mktemp follows TMPDIR; run with TMPDIR set to a folder of yours when /tmp is not wanted
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT

  cat > "$work/canned.c" <<'EOF'
#include <stdio.h>

__attribute__((noinline)) int vox_canned_frame(int x) {
  return x * 3;
}

int main(void) {
  printf("%d\n", vox_canned_frame(2));
  return 0;
}
EOF
  # the function's entry (nm's address) is on the line of its signature
  line=$(grep -n 'int vox_canned_frame' "$work/canned.c" | cut -d: -f1)
  # -O0 keeps the function as its own symbol; -g gives it its lines
  cc -g -O0 -o "$work/vox-client-selftest" "$work/canned.c"
  hex=$(nm "$work/vox-client-selftest" | awk '$NF == "vox_canned_frame" { print $1 }')
  [ -n "$hex" ] || { echo "FAIL: nm finds no vox_canned_frame"; exit 1; }

  # the store as steam.yml lays it out, with the debug info only
  mkdir -p "$work/store/abcdef0123/linux-x64"
  objcopy --only-keep-debug "$work/vox-client-selftest" \
    "$work/store/abcdef0123/linux-x64/vox-client-selftest.debug"

  # the bundle: a manifest naming the build's triple (so no --target is needed), a crash record
  # whose frame 1 is a return address (one byte past the entry), a stale run with no commit, and
  # a record bigger than the reader's cap (not read)
  python3 - "$work/bundle.zip" "$((16#$hex))" <<'PY'
import json, sys, zipfile

path, addr = sys.argv[1], int(sys.argv[2])
record = {
    "kind": "panic", "time": 1700000000, "commit": "abcdef0123", "thread": "main",
    "message": "canned frames", "location": "", "backtrace": "",
    "frames": [
        {"module": "/opt/vox/vox-client-selftest", "base": 0, "offset": addr},
        {"module": "/opt/vox/vox-client-selftest", "base": 0, "offset": addr + 1},
        {"module": "/usr/lib/libc.so.6", "base": 0, "offset": 4096},
    ],
}
stale = {
    "kind": "unknown", "time": 1700000001, "commit": "unknown", "thread": "unnamed",
    "message": "", "location": "", "backtrace": "", "frames": [],
}
manifest = {
    "schema": 1,
    "build": {"version": "0.4.0", "commit": "abcdef0123", "protocol": 17,
              "target": "x86_64-unknown-linux-gnu", "profile": "release-sym", "steam": False},
}
with zipfile.ZipFile(path, "w") as z:
    z.writestr("manifest.json", json.dumps(manifest))
    z.writestr("crash/1700000000.json", json.dumps(record))
    z.writestr("crash/1700000001.json", json.dumps(stale))
    z.writestr("crash/1700000002.json", " " * (1024 * 1024 + 1))
PY

  out=$(bash "$0" --symbols "$work/store" "$work/bundle.zip") \
    || { echo "FAIL: the script exited with an error"; exit 1; }
  echo "$out"
  if grep -qF 'vox_canned_frame' <<<"$out" && grep -qF "canned.c:$line" <<<"$out" \
    && grep -qF 'no symbols' <<<"$out" && grep -qF 'target linux-x64' <<<"$out" \
    && grep -qF 'skipped' <<<"$out" && grep -qF 'not read' <<<"$out"; then
    echo PASS
  else
    echo "FAIL: the frames were not named as expected (wanted vox_canned_frame at canned.c:$line)"
    exit 1
  fi
}

symbols="" target="" input="" mode=run
while [ "$#" -gt 0 ]; do
  case "$1" in
    --self-test) mode=self ;;
    --symbols) [ "$#" -ge 2 ] || usage; symbols=$2; shift ;;
    --target) [ "$#" -ge 2 ] || usage; target=$2; shift ;;
    -h | --help) usage ;;
    -*) usage ;;
    *) input=$1 ;;
  esac
  shift
done

if [ "$mode" = self ]; then
  self_test
  exit 0
fi

[ -n "$symbols" ] && [ -n "$input" ] || usage
[ -d "$symbols" ] || { echo "no symbol folder: $symbols" >&2; exit 1; }
[ -f "$input" ] || { echo "no such file: $input" >&2; exit 1; }

python3 - "$symbols" "$target" "$input" <<'PY'
import json, os, re, shutil, subprocess, sys, zipfile

symbols, target_arg, path = sys.argv[1:4]
# the commit and the module name become path parts: only these shapes are looked up
COMMIT = re.compile(r"^[0-9a-f]{7,40}$")
MODULE = re.compile(r"^[A-Za-z0-9._+-]{1,128}$")
TARGET = re.compile(r"^[a-z0-9-]{1,32}$")
# the store's folder for each build triple vox-support's manifest can name (build.rs sets TARGET);
# the two macOS arches are one universal binary in the store
STORE = {
    "x86_64-unknown-linux-gnu": "linux-x64",
    "x86_64-pc-windows-msvc": "windows-x64",
    "aarch64-apple-darwin": "macos-universal",
    "x86_64-apple-darwin": "macos-universal",
}
# the most of an entry that is read: crash.rs MAX_READ. A bigger entry is not read at all.
MAX_READ = 1024 * 1024

def die(msg):
    print(msg, file=sys.stderr)
    sys.exit(1)

def read_capped(f):
    raw = f.read(MAX_READ + 1)
    return None if len(raw) > MAX_READ else raw

def entries(path):
    # a bundle is a zip of manifest.json and crash/<time>.json; a crash record can also be given on
    # its own, with no manifest. Returns the manifest's bytes (or None) and (name, bytes) pairs,
    # where the bytes are None for an entry over MAX_READ.
    if zipfile.is_zipfile(path):
        with zipfile.ZipFile(path) as z:
            names = sorted(z.namelist())
            manifest = None
            if "manifest.json" in names:
                with z.open("manifest.json") as f:
                    manifest = read_capped(f)
            crashes = []
            for name in names:
                if name.startswith("crash/") and name.endswith(".json"):
                    with z.open(name) as f:
                        crashes.append((name, read_capped(f)))
            return manifest, crashes
    with open(path, "rb") as f:
        return None, [(path, read_capped(f))]

manifest, crashes = entries(path)

# the target: --target when given, else the manifest's build triple mapped to the store's folder
triple = None
if manifest is not None:
    try:
        triple = json.loads(manifest)["build"]["target"]
    except (ValueError, KeyError, TypeError):
        triple = None
if target_arg:
    target = target_arg
elif triple in STORE:
    target = STORE[triple]
elif triple is None:
    die("no build target in the input (no manifest.json): give --target <name>")
else:
    die(f"the manifest's build target {triple!r} has no store folder here: give --target <name>")
if not TARGET.match(target):
    die(f"odd target: {target}")

records = []
for name, raw in crashes:
    if raw is None:
        print(f"== {name}  not read: bigger than {MAX_READ} bytes")
        continue
    try:
        rec = json.loads(raw)
    except ValueError:
        die(f"{name}: not JSON")
    if not isinstance(rec, dict) or not isinstance(rec.get("commit"), str) \
            or not isinstance(rec.get("frames"), list):
        die(f"{name}: not a crash record (no commit or frames)")
    records.append((name, rec))
if not crashes:
    die("no crash records in it (crash/*.json)")

addr2line = shutil.which("addr2line")
llvm = shutil.which("llvm-symbolizer")
if not addr2line and not llvm:
    die("neither addr2line nor llvm-symbolizer is on PATH")

def lookup(debug, offset):
    if addr2line:
        cmd = [addr2line, "-f", "-C", "-e", debug, hex(offset)]
    else:
        cmd = [llvm, f"--obj={debug}", "--functions=linkage", "--demangle", hex(offset)]
    try:
        out = subprocess.run(cmd, capture_output=True, text=True, timeout=30, check=False).stdout
    except (OSError, subprocess.TimeoutExpired) as e:
        return "??", f"({e})"
    lines = out.splitlines()
    func = lines[0] if lines else "??"
    loc = lines[1] if len(lines) > 1 else "??"
    return func, loc

for name, rec in records:
    commit = rec["commit"]
    head = f"== {name}  commit {commit}  target {target}"
    if not COMMIT.match(commit):
        # a stale run, or a build made without its commit: there is no folder to look in
        print(f"{head}  no build commit: skipped")
        continue
    print(head)
    for i, fr in enumerate(rec["frames"]):
        ok = isinstance(fr, dict) and isinstance(fr.get("module"), str) \
            and isinstance(fr.get("offset"), int) and not isinstance(fr.get("offset"), bool) \
            and fr["offset"] >= 0
        if not ok:
            die(f"{name}: frame {i} has no module or offset")
        module, offset = os.path.basename(fr["module"].replace("\\", "/")), fr["offset"]
        where = f"  #{i:<3} {module}+0x{offset:x}"
        if not MODULE.match(module):
            print(f"{where}  odd module name, not looked up")
            continue
        debug = os.path.join(symbols, commit, target, module + ".debug")
        if not os.path.isfile(debug):
            print(f"{where}  no symbols: {debug}")
            continue
        # frame 0 is where the program stopped; the others are return addresses, one past the call
        at = offset if i == 0 else max(offset - 1, 0)
        func, loc = lookup(debug, at)
        print(f"{where}  {func}  {loc}")
PY
