#!/usr/bin/env python3
"""Write the launcher's updater file, latest.json, from the signed updater artifacts.

    launcher_latest.py <folder> --version vX.Y.Z --out latest.json [--notes TEXT]
    launcher_latest.py --self-test

<folder> holds the files launcher.yml builds, named vox-launcher-<version>-<platform>.<ext>, each
with the signature Tauri wrote beside it (<file>.sig):

    vox-launcher-<version>-windows-x64-setup.exe     -> windows-x86_64
    vox-launcher-<version>-macos-universal.app.tar.gz -> darwin-aarch64 and darwin-x86_64
    vox-launcher-<version>-linux-x64.AppImage         -> linux-x86_64

All three must be there, each with its signature, or nothing is written: a latest.json that
leaves a system out would strand its users on the old launcher. Each URL is
https://vox.fail/dl/launcher/<version>/<file> (docs/design/launcher.md, "Formats (as built)"),
which is where launcher.yml's r2 job puts the file. The updater wants the version without its
leading v. pub_date is the tagged commit's time (SOURCE_DATE_EPOCH) when set, else now.
Standard library only.
"""

import json
import os
import re
import sys
import tempfile
import time
from pathlib import Path

BASE = "https://vox.fail/dl/launcher"
# the same shape as a game version id (docs/design/launcher.md), and the key shape the edge serves
VERSION_RE = re.compile(r"v[A-Za-z0-9._-]{1,63}")
# file suffix after "vox-launcher-<version>-" and the updater platforms it serves
ARTIFACTS = [
    ("windows-x64-setup.exe", ["windows-x86_64"]),
    ("macos-universal.app.tar.gz", ["darwin-aarch64", "darwin-x86_64"]),
    ("linux-x64.AppImage", ["linux-x86_64"]),
]


def fail(msg: str):
    sys.exit(f"launcher_latest: {msg}")


def build(folder: Path, version: str, notes: str, when: int) -> dict:
    if not VERSION_RE.fullmatch(version):
        fail(f"odd version: {version}")
    platforms = {}
    for suffix, keys in ARTIFACTS:
        name = f"vox-launcher-{version}-{suffix}"
        file, sig = folder / name, folder / f"{name}.sig"
        if not file.is_file():
            fail(f"no {name} in {folder}")
        if not sig.is_file():
            fail(f"no signature {name}.sig in {folder}")
        text = sig.read_text(encoding="utf-8").strip()
        if not text or "\n" in text:
            fail(f"{name}.sig is empty or not one line")
        for key in keys:
            platforms[key] = {"signature": text, "url": f"{BASE}/{version}/{name}"}
    return {
        "version": version[1:],
        "notes": notes,
        "pub_date": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(when)),
        "platforms": platforms,
    }


def self_test() -> None:
    def refuses(fn):
        try:
            fn()
        except SystemExit:
            return True
        return False

    with tempfile.TemporaryDirectory() as tmp:
        d = Path(tmp)
        v = "v0.2.0-rc.1"
        for suffix, _ in ARTIFACTS:
            name = f"vox-launcher-{v}-{suffix}"
            (d / name).write_bytes(b"x")
            (d / f"{name}.sig").write_text(f"sig-{suffix}\n", encoding="utf-8")
        doc = build(d, v, "", 1795700000)
        assert doc["version"] == "0.2.0-rc.1", doc
        assert doc["pub_date"] == "2026-11-26T13:33:20Z", doc["pub_date"]
        assert set(doc["platforms"]) == {"windows-x86_64", "darwin-aarch64", "darwin-x86_64", "linux-x86_64"}
        win = doc["platforms"]["windows-x86_64"]
        assert win["signature"] == "sig-windows-x64-setup.exe", win
        assert win["url"] == f"{BASE}/{v}/vox-launcher-{v}-windows-x64-setup.exe", win
        assert doc["platforms"]["darwin-aarch64"] == doc["platforms"]["darwin-x86_64"]
        assert refuses(lambda: build(d, "0.2.0", "", 0)), "a version without v"
        assert refuses(lambda: build(d, "v../x", "", 0)), "a version with a slash"
        assert refuses(lambda: build(d, "v9.9.9", "", 0)), "files for another version"
        (d / f"vox-launcher-{v}-linux-x64.AppImage.sig").unlink()
        assert refuses(lambda: build(d, v, "", 0)), "a missing signature"
    print("ok")


def main() -> None:
    args = sys.argv[1:]
    if args == ["--self-test"]:
        self_test()
        return
    opts, pos, i = {}, [], 0
    while i < len(args):
        if args[i] in ("--version", "--out", "--notes"):
            if i + 1 >= len(args):
                sys.exit(__doc__)
            opts[args[i]] = args[i + 1]
            i += 2
        elif args[i].startswith("--"):
            sys.exit(__doc__)
        else:
            pos.append(args[i])
            i += 1
    if len(pos) != 1 or "--version" not in opts or "--out" not in opts:
        sys.exit(__doc__)
    try:
        when = int(os.environ["SOURCE_DATE_EPOCH"]) if "SOURCE_DATE_EPOCH" in os.environ else int(time.time())
    except ValueError:
        fail("SOURCE_DATE_EPOCH is not a number")
    doc = build(Path(pos[0]), opts["--version"], opts.get("--notes", ""), when)
    Path(opts["--out"]).write_text(json.dumps(doc, indent=2) + "\n", encoding="utf-8", newline="\n")
    print(f"launcher_latest: wrote {opts['--out']} for {opts['--version']}")


if __name__ == "__main__":
    main()
