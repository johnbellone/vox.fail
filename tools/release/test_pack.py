#!/usr/bin/env python3
"""Tests for pack.py: the same files make the same bytes, the manifest catches changes, programs
stay programs, and odd inputs are refused. Run: python3 tools/release/test_pack.py"""

import hashlib
import os
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path

PACK = Path(__file__).with_name("pack.py")


def run(*args, env=None, ok=True):
    r = subprocess.run([sys.executable, str(PACK), *map(str, args)], capture_output=True, text=True, env=env)
    if ok and r.returncode != 0:
        raise AssertionError(f"pack.py {args} failed: {r.stderr}")
    return r


def digest(p: Path) -> str:
    return hashlib.sha256(p.read_bytes()).hexdigest()


class Pack(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.stage = self.root / "stage"
        (self.stage / "data" / "levels").mkdir(parents=True)
        (self.stage / "assets").mkdir()
        (self.stage / "vox-avatar").write_bytes(b"\x7fELF program")
        os.chmod(self.stage / "vox-avatar", 0o755)
        (self.stage / "data" / "blocks.json").write_text('{"blocks": []}')
        (self.stage / "data" / "levels" / "void.json").write_text("{}")
        (self.stage / "assets" / "icon.png").write_bytes(b"\x89PNG")

    def tearDown(self):
        self.tmp.cleanup()

    def test_tar_is_reproducible_and_keeps_programs(self):
        a, b = self.root / "a" / "x-linux.tar.gz", self.root / "b" / "x-linux.tar.gz"
        run("pack", self.stage, a)
        os.utime(self.stage / "data" / "blocks.json", (1, 1))  # a different date changes nothing
        run("pack", self.stage, b)
        self.assertEqual(digest(a), digest(b))
        with tarfile.open(a) as t:
            names = t.getnames()
            self.assertEqual(names[0], "x-linux")
            self.assertIn("x-linux/MANIFEST.sha256", names)
            self.assertEqual(t.getmember("x-linux/vox-avatar").mode, 0o755)
            self.assertEqual(t.getmember("x-linux/data/blocks.json").mode, 0o644)
            self.assertEqual({m.uid for m in t.getmembers()}, {0})
            self.assertEqual(names, sorted(names))

    def test_source_date_epoch_sets_the_dates(self):
        out = self.root / "x.tar.gz"
        run("pack", self.stage, out, env={**os.environ, "SOURCE_DATE_EPOCH": "1700000000"})
        with tarfile.open(out) as t:
            self.assertEqual({m.mtime for m in t.getmembers()}, {1700000000})

    def test_zip_is_reproducible_and_marks_forced_programs(self):
        os.chmod(self.stage / "vox-avatar", 0o644)  # as on a Windows runner
        a, b = self.root / "a" / "x-windows.zip", self.root / "b" / "x-windows.zip"
        run("pack", self.stage, a, "--exec", "vox-avatar")
        run("pack", self.stage, b, "--exec", "vox-avatar")
        self.assertEqual(digest(a), digest(b))
        with zipfile.ZipFile(a) as z:
            self.assertIn("x-windows/data/levels/void.json", z.namelist())
            self.assertEqual((z.getinfo("x-windows/vox-avatar").external_attr >> 16) & 0o777, 0o755)

    def test_manifest_catches_changes_and_strays(self):
        out = self.root / "x.tar.gz"
        run("pack", self.stage, out, "--top", "unpacked")
        with tarfile.open(out) as t:
            t.extractall(self.root / "u", filter="data")
        unpacked = self.root / "u" / "unpacked"
        self.assertIn("all 4 files match", run("verify", unpacked).stdout)
        (unpacked / "data" / "blocks.json").write_text("tampered")
        (unpacked / "extra.dll").write_text("x")
        (unpacked / "assets" / "icon.png").unlink()
        r = run("verify", unpacked, ok=False)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("changed: data/blocks.json", r.stdout)
        self.assertIn("missing: assets/icon.png", r.stdout)
        self.assertIn("not in the manifest: extra.dll", r.stdout)

    def test_sums_lists_by_name_for_sha256sum(self):
        a, b = self.root / "b.zip", self.root / "a.tar.gz"
        a.write_bytes(b"one")
        b.write_bytes(b"two")
        sums = self.root / "SHA256SUMS"
        run("sums", sums, a, b)
        lines = sums.read_text().splitlines()
        self.assertEqual(len(lines), 2)
        self.assertEqual(lines, sorted(lines))
        self.assertIn(f"{digest(b)}  a.tar.gz", lines)

    def test_refusals(self):
        self.assertNotEqual(run("pack", self.stage, self.root / "x.7z", ok=False).returncode, 0)
        self.assertNotEqual(run("pack", self.stage, self.root / "x.zip", "--top", "../up", ok=False).returncode, 0)
        self.assertNotEqual(run("pack", self.stage, self.root / "x.zip", "--exec", "nope", ok=False).returncode, 0)
        os.symlink("data", self.stage / "link")
        self.assertIn("symbolic link", run("pack", self.stage, self.root / "x.zip", ok=False).stderr)


if __name__ == "__main__":
    unittest.main()
