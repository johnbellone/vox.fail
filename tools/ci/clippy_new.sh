#!/usr/bin/env bash
# Fail when clippy reports a warning or error on a line that this branch adds.
# Why: the tree already has clippy warnings, so "clippy -D warnings" would fail on code the change
# never touched. This counts only the warnings on added lines, so old ones stay as they are and no
# new one gets in. It reads cargo's JSON (--message-format=json), not the human text, because the
# human text changes with the terminal (CARGO_TERM_COLOR puts colour codes in it); a check that
# matched that text found nothing and passed a tree with 131 warnings.
# Usage: tools/ci/clippy_new.sh <base-ref>   (e.g. origin/main; the base must be fetched)
#        tools/ci/clippy_new.sh --self-test  (the parsers on canned text; no cargo)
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
import json
import os
import re
import sys

# One hunk header: "@@ -a[,b] +c[,d] @@". A missing count means 1.
HUNK = re.compile(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")


def norm(path):
    """A path as the repository writes it: no leading ./, no doubled or trailing separators."""
    return os.path.normpath(path)


def diff_path(target):
    """The path named by a '+++ ' line, or None for /dev/null (a deleted file)."""
    # git puts a TAB after a name that contains a space, and quotes some names.
    target = target.rstrip("\t")
    if len(target) >= 2 and target[0] == '"' and target[-1] == '"':
        target = target[1:-1]
    if target == "/dev/null":
        return None
    if not target.startswith("b/"):
        raise SystemExit(f"clippy_new: unexpected diff header: +++ {target}")
    return norm(target[2:])


def added_lines(diff_text):
    """Map each new-side path to the set of line numbers the diff adds."""
    added = {}
    path = None
    old_left = new_left = 0  # lines the open hunk still owes on each side
    new_line = 0
    for raw in diff_text.split("\n"):
        line = raw.rstrip("\r")
        if old_left or new_left:
            # Inside a hunk the counts say what each line is. So an added line whose text is
            # "++ b/x" (it reads "+++ b/x") is content, not a new file header.
            if line.startswith("+") and new_left > 0:
                added.setdefault(path, set()).add(new_line)
                new_line += 1
                new_left -= 1
            elif line.startswith("-") and old_left > 0:
                old_left -= 1
            elif line.startswith(" ") and old_left > 0 and new_left > 0:
                old_left -= 1
                new_left -= 1
                new_line += 1
            elif line.startswith("\\"):
                continue  # "\ No newline at end of file" counts for neither side
            else:
                raise SystemExit(f"clippy_new: malformed diff line inside a hunk: {line!r}")
            continue
        if line.startswith("diff --git "):
            path = None
        elif line.startswith("@@"):
            m = HUNK.match(line)
            if not m:
                raise SystemExit(f"clippy_new: unparsed hunk header: {line!r}")
            new_line = int(m.group(3))
            old_left = int(m.group(2)) if m.group(2) is not None else 1
            new_left = int(m.group(4)) if m.group(4) is not None else 1
        elif line.startswith("+++ "):
            path = diff_path(line[4:])
    if old_left or new_left:
        raise SystemExit("clippy_new: the diff ends inside a hunk")
    return added


def parse_clippy(clippy_text):
    """Read cargo's JSON stream: (reasons seen, build success or None, diagnostics).

    A diagnostic is (level, text, primary spans); a primary span is (path, line_start, line_end).
    Lines that are not JSON (colour codes, stray output) are skipped, so they cannot stop the
    check and do not count as diagnostics.
    """
    reasons = set()
    build_success = None
    diags = []
    for raw in clippy_text.split("\n"):
        line = raw.strip()
        if not line.startswith("{"):
            continue
        try:
            obj = json.loads(line)
        except ValueError:
            continue
        if not isinstance(obj, dict) or not isinstance(obj.get("reason"), str):
            continue
        reason = obj["reason"]
        reasons.add(reason)
        if reason == "build-finished":
            build_success = obj.get("success")
        if reason != "compiler-message":
            continue
        msg = obj.get("message")
        if not isinstance(msg, dict) or msg.get("level") not in ("warning", "error"):
            continue
        spans = []
        for span in msg.get("spans") or []:
            if not isinstance(span, dict) or span.get("is_primary") is not True:
                continue
            fname = span.get("file_name")
            start, end = span.get("line_start"), span.get("line_end")
            if not isinstance(fname, str) or type(start) is not int or type(end) is not int:
                continue
            spans.append((norm(fname), start, max(start, end)))
        diags.append((msg["level"], str(msg.get("message", "")), spans))
    return reasons, build_success, diags


def analyse(diff_text, clippy_text):
    """Return (hits, total). A hit is (path, line, level, text): a primary span whose lines
    include a line this diff adds. total counts every warning or error in the stream."""
    added = added_lines(diff_text)
    reasons, build_success, diags = parse_clippy(clippy_text)
    if not reasons & {"compiler-artifact", "build-finished"}:
        raise SystemExit(
            "clippy_new: the clippy output has no compiler-artifact or build-finished line; "
            "the parser saw nothing"
        )
    if "build-finished" in reasons and build_success is not True:
        raise SystemExit("clippy_new: cargo reports that the build did not succeed")
    hits = []
    seen = set()
    for level, text, spans in diags:
        for path, start, end in spans:
            if any(start <= n <= end for n in added.get(path, ())):
                key = (path, start, level, text)
                if key not in seen:
                    seen.add(key)
                    hits.append(key)
    return hits, len(diags)


def check(diff_path, clippy_path):
    with open(diff_path, encoding="utf-8", errors="replace") as f:
        diff_text = f.read()
    with open(clippy_path, encoding="utf-8", errors="replace") as f:
        clippy_text = f.read()
    hits, total = analyse(diff_text, clippy_text)
    for path, line, level, text in hits:
        print(f"{path}:{line}: {level}: {text}")
    print(f"clippy: {total} warning(s) or error(s) in the workspace; {len(hits)} on lines this change adds")
    return 1 if hits else 0


def rendered(clippy_path):
    """Print cargo's own text for each diagnostic, so a failed build shows its errors."""
    with open(clippy_path, encoding="utf-8", errors="replace") as f:
        text = f.read()
    for raw in text.split("\n"):
        line = raw.strip()
        if not line.startswith("{"):
            continue
        try:
            obj = json.loads(line)
        except ValueError:
            continue
        if isinstance(obj, dict) and obj.get("reason") == "compiler-message":
            msg = obj.get("message")
            if isinstance(msg, dict) and isinstance(msg.get("rendered"), str):
                sys.stdout.write(msg["rendered"])
    return 0


DIFF = "\n".join([
    "diff --git a/new.rs b/new.rs",
    "new file mode 100644",
    "index 0000000..1111111",
    "--- /dev/null",
    "+++ b/new.rs",
    "@@ -0,0 +1,3 @@",
    "+fn a() {}",
    "+fn b() {}",
    "+fn c() {}",
    "diff --git a/gone.rs b/gone.rs",
    "deleted file mode 100644",
    "index 2222222..0000000",
    "--- a/gone.rs",
    "+++ /dev/null",
    "@@ -1,2 +0,0 @@",
    "-fn d() {}",
    "-fn e() {}",
    "diff --git a/old.rs b/moved.rs",
    "similarity index 90%",
    "rename from old.rs",
    "rename to moved.rs",
    "index 3333333..4444444 100644",
    "--- a/old.rs",
    "+++ b/moved.rs",
    "@@ -5 +5,2 @@ fn f() {",
    "-let x = 1;",
    "+let x = 2;",
    "+let y = 3;",
    "diff --git a/src/tricky.rs b/src/tricky.rs",
    "index 5555555..6666666 100644",
    "--- a/src/tricky.rs",
    "+++ b/src/tricky.rs",
    "@@ -3,0 +4,2 @@",
    "+++ b/evil.rs",
    "+--- a/evil.rs",
    "@@ -10 +10 @@",
    "-old",
    "\\ No newline at end of file",
    "+new",
    "\\ No newline at end of file",
    "diff --git a/dir with space/s.rs b/dir with space/s.rs",
    "--- a/dir with space/s.rs\t",
    "+++ b/dir with space/s.rs\t",
    "@@ -1 +1 @@",
    "-x",
    "+y",
    "",
])

# new.rs 1-3 (new file), moved.rs 5-6 (rename), src/tricky.rs 4, 5 and 10, a spaced name at 1.
# gone.rs adds nothing, so it has no entry and its lines are not given to new.rs.
DIFF_ADDED = {
    "new.rs": {1, 2, 3},
    "moved.rs": {5, 6},
    "src/tricky.rs": {4, 5, 10},
    "dir with space/s.rs": {1},
}


def cmsg(file_name, start, end, level, text, primary=True):
    """One cargo compiler-message line, as cargo writes it."""
    return json.dumps({
        "reason": "compiler-message",
        "package_id": "vox-core 0.1.0",
        "target": {"name": "vox-core"},
        "message": {
            "message": text,
            "code": None,
            "level": level,
            "spans": [{
                "file_name": file_name, "byte_start": 0, "byte_end": 1,
                "line_start": start, "line_end": end, "column_start": 1, "column_end": 2,
                "is_primary": primary, "text": [], "label": None,
                "suggested_replacement": None, "suggestion_applicability": None,
                "expansion": None,
            }],
            "children": [],
            "rendered": f"{level}: {text}\n",
        },
    })


ARTIFACT = json.dumps({
    "reason": "compiler-artifact", "package_id": "vox-core 0.1.0", "target": {"name": "vox-core"},
    "profile": {}, "features": [], "filenames": [], "executable": None, "fresh": False,
})
FINISHED = json.dumps({"reason": "build-finished", "success": True})

GOOD_STREAM = "\n".join([
    ARTIFACT,
    cmsg("./new.rs", 2, 2, "warning", "hit: primary span on an added line"),
    cmsg("new.rs", 9, 9, "warning", "miss: primary span on a line not added"),
    cmsg("src/tricky.rs", 9, 11, "warning", "hit: multi-line primary span covers added line 10"),
    cmsg("moved.rs", 5, 5, "warning", "miss: non-primary span on an added line", primary=False),
    cmsg("new.rs", 1, 1, "note", "miss: a note is not a warning"),
    # Colour codes in the short format, and a truncated JSON line: neither crashes or counts.
    "\x1b[1m\x1b[93mwarning\x1b[0m\x1b[1m: unused variable: `b`\x1b[0m",
    "\x1b[1m\x1b[38;5;9mnew.rs:2:1: warning: coloured\x1b[0m",
    '{"reason": "compiler-message", "message": {',
    "   \x1b[32m Compiling\x1b[0m vox-core v0.1.0",
    "",
    FINISHED,
])

GOOD_HITS = [
    ("new.rs", 2, "warning", "hit: primary span on an added line"),
    ("src/tricky.rs", 9, "warning", "hit: multi-line primary span covers added line 10"),
]


def self_test():
    got = added_lines(DIFF)
    if got != DIFF_ADDED:
        raise SystemExit(f"self-test: added lines {got} != {DIFF_ADDED}")
    hits, total = analyse(DIFF, GOOD_STREAM)
    if hits != GOOD_HITS or total != 4:
        raise SystemExit(f"self-test: expected hits {GOOD_HITS} and total 4, got {hits} and {total}")
    clean_hits, clean_total = analyse("", "\n".join([ARTIFACT, FINISHED]))
    if clean_hits != [] or clean_total != 0:
        raise SystemExit("self-test: a clean build must give no hits and no warnings")
    # The parser must refuse a stream it cannot read, not report zero.
    saw_nothing = {
        "only colour codes": "\x1b[1mCompiling\x1b[0m vox-core",
        "empty": "",
        "build reported failure": json.dumps({"reason": "build-finished", "success": False}),
    }
    for name, stream in saw_nothing.items():
        try:
            analyse(DIFF, stream)
        except SystemExit:
            continue
        raise SystemExit(f"self-test: a stream with {name} was accepted")
    print(f"self-test ok: {len(GOOD_HITS)} hits on added lines, 2 misses, colour and junk lines skipped")
    return 0


if sys.argv[1:2] == ["self-test"]:
    sys.exit(self_test())
if sys.argv[1:2] == ["check"]:
    sys.exit(check(sys.argv[2], sys.argv[3]))
if sys.argv[1:2] == ["rendered"]:
    sys.exit(rendered(sys.argv[2]))
sys.exit("usage: clippy_new.py self-test | check <diff> <clippy.json> | rendered <clippy.json>")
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

# Only committed changes count: the diff runs from the merge base to HEAD. core.quotepath=off
# keeps non-ASCII names readable; the parser takes the names as git writes them.
git -c core.quotepath=off diff -U0 --no-color --no-ext-diff "$base_sha" HEAD > "$tmp/diff.txt"

# Cargo's colour setting must not reach the JSON (the parser reads JSON, so colour is off here
# and in the cargo call).
export CARGO_TERM_COLOR=never
status=0
cargo clippy --workspace --all-targets --locked --color never --message-format=json > "$tmp/clippy.json" || status=$?
if [[ $status -ne 0 ]]; then
  # A failed build (not a lint) gives no complete picture, so stop here and show the rendered
  # errors. Cargo's own stderr is already in the log.
  python3 "$tmp/clippy_new.py" rendered "$tmp/clippy.json" | tail -n 80 >&2 || true
  echo "clippy_new: cargo clippy exited $status" >&2
  exit 1
fi

python3 "$tmp/clippy_new.py" check "$tmp/diff.txt" "$tmp/clippy.json"
