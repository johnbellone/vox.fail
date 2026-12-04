#!/usr/bin/env bash
# Support bundles, end to end on this machine (docs/design/support-bundles.md, sections 5, 6 and 11):
#
#   crash -> prompt -> bundle -> upload -> moderator fetch
#
#   1. a local vox-server (a yard world) and a local vox-directory, with two accounts, Mod and Pat,
#      and Mod made a pack moderator (the directory reads its flags at start, so it starts twice)
#   2. a client that is killed with kill -9 after 15 s (a run that dies with no panic)
#   3. the next start shows the one-time "Send a report" screen in the world; VOX_SCREENSHOT saves it
#      to prompt.png. No log line marks the screen opening, so the script checks the record that makes
#      the screen due, and prompt.png must be looked at by a person
#   4. `vox-client --support-bundle` makes bundle.zip; python checks its entries for the player's
#      name, the home folder and a loopback address
#   5. tools/dev/support_e2e.ts runs the real Worker (apps/edge/src/worker.ts) over the local
#      directory: upload as a guest, the guest limit, the moderator's read, the refusals
#   6. the servers this script started are stopped
#
# Everything is written under $HOME/.cache/voxtmp/support-e2e/ (it is emptied first). Nothing goes to
# /tmp. Prints one PASS or FAIL line per check. A failed check is counted and the run goes on; the
# script exits 1 at the end (a `die` stops at once). It fails before starting if 127.0.0.1:7791 or
# 7792 is already taken, and it stops only the processes it started.
#
# Usage: tools/dev/support_e2e.sh          (needs a display: DISPLAY or WAYLAND_DISPLAY)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

export TMPDIR="$HOME/.cache/voxtmp"
E2E="$TMPDIR/support-e2e"
rm -rf "$E2E"
mkdir -p "$E2E"

SERVER_URL="ws://127.0.0.1:7791/ws"
DIRECTORY_URL="http://127.0.0.1:7792"
HOME_DIR="$E2E/home"
SERVER_PID=""
DIR_PID=""
CLIENT_PID=""
FAILS=0

die() {
  echo "FAIL $*" >&2
  exit 1
}

say() { printf '\n== %s\n' "$*"; }

# one check line; a FAIL is counted and the run goes on to the next check
verdict() {
  local ok="$1"; shift
  if [ "$ok" = 1 ]; then echo "PASS $*"; else echo "FAIL $*"; FAILS=$((FAILS + 1)); fi
}

stop_pid() {
  local pid="$1"
  if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
    kill "$pid" 2>/dev/null || true
    for _ in $(seq 1 40); do kill -0 "$pid" 2>/dev/null || break; sleep 0.25; done
    kill -9 "$pid" 2>/dev/null || true
  fi
  [ -n "$pid" ] && wait "$pid" 2>/dev/null || true
}

# on any exit, stop only the processes this script started
cleanup() {
  stop_pid "$CLIENT_PID"
  stop_pid "$DIR_PID"
  stop_pid "$SERVER_PID"
}
trap cleanup EXIT

# fails if something already accepts on the port: a check would then pass against that other process
ensure_free() {
  local port="$1"
  if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
    die "127.0.0.1:$port is already taken by another process: stop it first (this script kills only what it started)"
  fi
}

# polls a TCP port until it accepts. Our pid is checked first, so a port that answers is ours, and the
# run fails if the process named by pid ends first
wait_port() {
  local port="$1" pid="$2" name="$3" log="$4"
  for _ in $(seq 1 120); do
    if ! kill -0 "$pid" 2>/dev/null; then
      tail -n 20 "$log" >&2 || true
      die "$name exited before it listened on $port"
    fi
    if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then return 0; fi
    sleep 0.5
  done
  die "$name did not listen on $port in 60 s"
}

start_server() {
  ensure_free 7791
  ./target/release/vox-server --listen 127.0.0.1:7791 --name yard --db "$E2E/yard.db" \
    --seed data/levels/yard.json --no-snapshots --trust-moves > "$E2E/server.log" 2>&1 &
  SERVER_PID=$!
  wait_port 7791 "$SERVER_PID" "vox-server" "$E2E/server.log"
}

# the directory's flags (--pack-moderator) are read at start, so this runs again after the accounts exist
start_directory() {
  ensure_free 7792
  ./target/release/vox-directory --listen 127.0.0.1:7792 --db "$E2E/dir.db" --key "$E2E/directory.key" \
    --behind-proxy "$@" > "$E2E/directory.log" 2>&1 &
  DIR_PID=$!
  wait_port 7792 "$DIR_PID" "vox-directory" "$E2E/directory.log"
}

# a client run in the background; waits up to $2 seconds for it to end by itself, else fails
run_client_until_done() {
  local label="$1" secs="$2" log="$3"; shift 3
  "$@" > "$log" 2>&1 &
  CLIENT_PID=$!
  for _ in $(seq 1 $((secs * 2))); do
    kill -0 "$CLIENT_PID" 2>/dev/null || break
    sleep 0.5
  done
  if kill -0 "$CLIENT_PID" 2>/dev/null; then
    stop_pid "$CLIENT_PID"
    CLIENT_PID=""
    die "$label did not end in $secs s"
  fi
  wait "$CLIENT_PID" && verdict 1 "$label ended by itself" || verdict 0 "$label ended by itself (exit $?)"
  CLIENT_PID=""
}

# the same client arguments for every client run in this script (the data folder is the point)
CLIENT_ARGS=(--data-dir "$HOME_DIR" --world "$SERVER_URL" --name Sam --no-intro --directory "$DIRECTORY_URL")

if [ -z "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ]; then
  die "no display: the client draws a window (set DISPLAY, or run this under xvfb-run)"
fi

say "build (release: vox-client, vox-server, vox-directory)"
cargo build --release -p vox-client -p vox-server -p vox-directory > "$E2E/build.log" 2>&1 &
BUILD_PID=$!
for _ in $(seq 1 600); do
  kill -0 "$BUILD_PID" 2>/dev/null || break
  sleep 1
done
if kill -0 "$BUILD_PID" 2>/dev/null; then
  die "the build is still running after 10 minutes (see $E2E/build.log)"
fi
wait "$BUILD_PID" || { tail -n 30 "$E2E/build.log" >&2; die "cargo build failed"; }
verdict 1 "cargo build --release (vox-client, vox-server, vox-directory)"

say "1. start the servers; make Mod and Pat accounts; make Mod a pack moderator"
start_server
verdict 1 "vox-server listens on 127.0.0.1:7791 (yard)"
start_directory
verdict 1 "vox-directory listens on 127.0.0.1:7792 (no moderator yet)"
E2E="$E2E" DIRECTORY="$DIRECTORY_URL" bun tools/dev/support_e2e.ts signup
stop_pid "$DIR_PID"
DIR_PID=""
start_directory --pack-moderator Mod
verdict 1 "vox-directory restarted with --pack-moderator Mod"

say "2. crash: kill -9 a client after 15 s (no panic, so run.json is what is left)"
"$ROOT/target/release/vox-client" "${CLIENT_ARGS[@]}" > "$E2E/client-crash.log" 2>&1 &
CLIENT_PID=$!
sleep 15
if kill -0 "$CLIENT_PID" 2>/dev/null; then
  verdict 1 "client is running after 15 s"
else
  wait "$CLIENT_PID" 2>/dev/null || true
  die "the client exited before it was killed (see $E2E/client-crash.log)"
fi
kill -9 "$CLIENT_PID"
wait "$CLIENT_PID" 2>/dev/null || true
CLIENT_PID=""
verdict 1 "client killed with kill -9"
echo "-- $HOME_DIR after the kill:"
ls -la "$HOME_DIR"
echo "-- run.json:"
cat "$HOME_DIR/run.json"
echo
[ -f "$HOME_DIR/run.json" ] && verdict 1 "run.json is left by the killed run" || verdict 0 "run.json is left by the killed run"
[ -f "$HOME_DIR/crash/seen.txt" ] && verdict 0 "the killed run's record is not seen yet" || verdict 1 "the killed run's record is not seen yet (no crash/seen.txt)"

say "3. prompt: the next start shows the one-time Send a report screen in the world"
# the crash records in crash/, one path a line (none when the folder has no record)
crash_files() {
  local f
  for f in "$HOME_DIR"/crash/*.json; do [ -f "$f" ] && echo "$f"; done
  return 0
}
VOX_SCREENSHOT="$E2E/prompt.png" VOX_SCREENSHOT_AFTER=6 VOX_SCREENSHOT_SIZE=1280x720 \
  run_client_until_done "prompt run (VOX_SCREENSHOT)" 120 "$E2E/client-prompt.log" \
  "$ROOT/target/release/vox-client" "${CLIENT_ARGS[@]}"
echo "-- crash records after the start (the killed run became one):"
ls -la "$HOME_DIR/crash" 2>/dev/null || true
for f in "$HOME_DIR"/crash/*.json; do
  [ -f "$f" ] && { echo "-- $f:"; head -c 600 "$f"; echo; }
done
grep -h '\[crash\]' "$E2E/client-prompt.log" | sed 's/^/   /' || true
# the record that makes the screen due must be there after the start; the screen itself is only in prompt.png
records="$(crash_files)"
if [ -n "$records" ]; then verdict 1 "a crash record is in crash/ after the start (the screen is due for it)"; else verdict 0 "a crash record is in crash/ after the start"; fi
if [ -s "$E2E/prompt.png" ]; then verdict 1 "prompt.png written ($(stat -c %s "$E2E/prompt.png") bytes): LOOK AT IT, no log line shows the screen"; else verdict 0 "prompt.png written"; fi

say "4. bundle: vox-client --support-bundle, then check its entries"
"$ROOT/target/release/vox-client" --data-dir "$HOME_DIR" --support-bundle "$E2E/bundle.zip"
verdict 1 "bundle written: $E2E/bundle.zip"
python3 - "$E2E/bundle.zip" "$HOME_DIR" "$HOME" <<'PY' || FAILS=$((FAILS + 1))
import re, sys, zipfile

path, home_dir, home = sys.argv[1], sys.argv[2], sys.argv[3]
zf = zipfile.ZipFile(path)
print("entries:")
for info in zf.infolist():
    print(f"   {info.filename}  {info.file_size} bytes (stored {info.compress_size})")
# the text of every entry, decompressed: a name inside a deflated entry is not visible in the raw zip
text = b"".join(zf.read(i.filename) for i in zf.infolist()).decode("utf-8", "replace")
print("-- summary.txt:")
print("\n".join("   " + line for line in zf.read("summary.txt").decode("utf-8", "replace").splitlines()))
ok = True
checks = [
    ("the player's name 'Sam' is not in the bundle", re.search(r"\bSam\b", text) is None),
    ("the home folder is not in the bundle", home not in text and home_dir not in text),
    ("the user name is not in the bundle", (home.rsplit("/", 1)[-1] or "\0") not in text),
    ("no 127.0.0.1: address is in the bundle", "127.0.0.1:" not in text),
    ("the bundle has a crash record for the killed run", any(i.filename.startswith("crash") for i in zf.infolist())),
]
for label, good in checks:
    print(("PASS " if good else "FAIL ") + label)
    ok = ok and good
sys.exit(0 if ok else 1)
PY

say "5. upload and moderator fetch, through the real Worker (apps/edge/src/worker.ts)"
bundle="$E2E/bundle.zip"
E2E="$E2E" DIRECTORY="$DIRECTORY_URL" BUNDLE="$bundle" bun tools/dev/support_e2e.ts check \
  || FAILS=$((FAILS + 1))

say "6. stop the servers this script started"
stop_pid "$DIR_PID"
DIR_PID=""
stop_pid "$SERVER_PID"
SERVER_PID=""
verdict 1 "vox-directory and vox-server stopped"

echo
if [ "$FAILS" -eq 0 ]; then
  echo "ALL PASS (screenshot: $E2E/prompt.png)"
  exit 0
fi
echo "$FAILS FAIL(s) (see $E2E)"
exit 1
