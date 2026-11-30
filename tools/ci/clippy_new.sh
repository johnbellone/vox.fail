#!/usr/bin/env bash
# Fail when clippy reports a warning or error on a line that this branch adds.
# Why: the tree already has clippy warnings, so "clippy -D warnings" would fail on code the change
# never touched. This counts only the warnings on added lines, so old ones stay as they are and no
# new one gets in.
# Usage: tools/ci/clippy_new.sh <base-ref>   (e.g. origin/main; the base must be fetched)
#        tools/ci/clippy_new.sh --self-test  (the line matching on canned text; no cargo)
# Exits 0 with a count when no warning is on an added line; exits 1 and prints each one otherwise.
set -euo pipefail
cd "$(dirname "$0")/../.."

if [[ $# -ne 1 ]]; then
  echo "usage: tools/ci/clippy_new.sh <base-ref> | --self-test" >&2
  exit 2
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# The one Python program: both the self-test and the real check run this same file.
cat > "$tmp/clippy_new.py" <<'PY'
import os
import re
import sys

# One hunk header: "@@ -a[,b] +c[,d] @@". With -U0 the added lines are c .. c+d-1.
HUNK = re.compile(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@")
# clippy --message-format=short: "path:line:col: warning: text" or "error[E0000]: text".
DIAG = re.compile(
    r"^(?P<path>[^:\s][^:]*):(?P<line>\d+):(?P<col>\d+): (?P<level>warning|error)(?:\[[^\]]*\])?: (?P<msg>.*)$"
)


def added_lines(diff_text):
    """Map each new-side file path to the set of line numbers the diff adds."""
    added = {}
    path = None
    new_line = None  # next new-side line number inside a hunk; None outside one
    for raw in diff_text.splitlines():
        if raw.startswith("diff --git "):
            path = None
            new_line = None
        elif raw.startswith("@@"):
            m = HUNK.match(raw)
            if not m:
                raise ValueError(f"unparsed hunk header: {raw}")
            new_line = int(m.group(1))
        elif new_line is not None:
            # Inside a hunk a "+" line is an added line; "-" and "\" lines add nothing on the new side.
            if raw.startswith("+"):
                added.setdefault(path, set()).add(new_line)
                new_line += 1
        elif raw.startswith("+++ b/"):
            path = os.path.normpath(raw[len("+++ b/"):])
        # "+++ /dev/null" (a deleted file) leaves path unset, so it adds no lines.
    return added


def diagnostics(clippy_text):
    """Yield (path, line, level, message) for each located warning or error."""
    for raw in clippy_text.splitlines():
        m = DIAG.match(raw)
        if m:
            yield (
                os.path.normpath(m.group("path")),
                int(m.group("line")),
                m.group("level"),
                m.group("msg"),
            )


def find_hits(diff_text, clippy_text):
    """The diagnostics that point at a line the diff adds, in clippy's order."""
    added = added_lines(diff_text)
    return [
        (path, line, level, msg)
        for path, line, level, msg in diagnostics(clippy_text)
        if line in added.get(path, ())
    ]


DIFF = """diff --git a/crates/a/src/lib.rs b/crates/a/src/lib.rs
index 1111111..2222222 100644
--- a/crates/a/src/lib.rs
+++ b/crates/a/src/lib.rs
@@ -10,0 +11,2 @@ fn f() {
+    let a = 1;
+    let b = 2;
@@ -40 +42 @@ fn g() {
-    old();
+    new();
"""

CLIPPY = """crates/a/src/lib.rs:12:9: warning: unused variable: `b`
crates/a/src/lib.rs:30:5: warning: an old warning on a line this change does not add
crates/b/src/lib.rs:12:1: warning: the same line number, but in another file
crates/a/src/lib.rs:11:1: error[E0308]: mismatched types
"""


def self_test():
    parsed = list(diagnostics(CLIPPY))
    if len(parsed) != 4:
        raise SystemExit(f"self-test: expected 4 diagnostics, parsed {len(parsed)}")
    got = [(path, line, level) for path, line, level, _ in find_hits(DIFF, CLIPPY)]
    want = [("crates/a/src/lib.rs", 12, "warning"), ("crates/a/src/lib.rs", 11, "error")]
    if got != want:
        raise SystemExit(f"self-test: expected hits {want}, got {got}")
    print("self-test ok: 2 diagnostics on added lines (hits), 2 not on added lines")
    return 0


def check(diff_path, clippy_path):
    with open(diff_path, encoding="utf-8", errors="replace") as f:
        diff_text = f.read()
    with open(clippy_path, encoding="utf-8", errors="replace") as f:
        clippy_text = f.read()
    total = sum(1 for _ in diagnostics(clippy_text))
    hits = find_hits(diff_text, clippy_text)
    for path, line, level, msg in hits:
        print(f"{path}:{line}: {level}: {msg}")
    print(f"clippy: {total} warning(s) or error(s) in the workspace; {len(hits)} on lines this change adds")
    return 1 if hits else 0


if sys.argv[1] == "self-test":
    sys.exit(self_test())
sys.exit(check(sys.argv[2], sys.argv[3]))
PY

if [[ "$1" == "--self-test" ]]; then
  python3 "$tmp/clippy_new.py" self-test
  exit $?
fi

base="$1"
if ! base_sha=$(git merge-base "$base" HEAD); then
  echo "clippy_new: no merge base between $base and HEAD (fetch the base branch first)" >&2
  exit 2
fi

# Only committed changes count: the diff runs from the merge base to HEAD.
git diff -U0 --no-color --no-ext-diff "$base_sha" HEAD > "$tmp/diff.txt"

status=0
cargo clippy --workspace --all-targets --locked --message-format=short > "$tmp/clippy.txt" 2>&1 || status=$?
if [[ $status -ne 0 ]]; then
  # A failed build (not a lint) gives no complete picture, so stop here and show the end of the log.
  tail -n 80 "$tmp/clippy.txt" >&2
  echo "clippy_new: cargo clippy exited $status" >&2
  exit 1
fi

python3 "$tmp/clippy_new.py" check "$tmp/diff.txt" "$tmp/clippy.txt"
