#!/usr/bin/env python3
"""Tests for materials.py (the manifest validator, the writer and the repo's own manifest),
fetch_materials.py and build_materials.py (maps from originals and from our own noise).

    python3 tools/assets/test_materials.py      # prints OK, or the failing test and exits 1
"""
import contextlib
import copy
import hashlib
import io
import json
import os
import sys
import tempfile
import traceback
import urllib.request
import zipfile
from pathlib import Path

import numpy as np
from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parent))

import build_materials  # noqa: E402
import fetch_materials  # noqa: E402
import materials  # noqa: E402

GOOD_FILE = {
    "kind": "colour",
    "url": "https://ambientcg.com/download/Example.zip",
    "md5": "0123456789abcdef0123456789abcdef",
    "bytes": 1024,
}

GOOD_ENTRY = {
    "name": "granite",
    "source": "ambientcg",
    "asset_id": "Granite001",
    "licence": "CC0-1.0",
    "licence_url": "https://ambientcg.com/view?id=Granite001",
    "retrieved": "2026-12-01",
    "files": [GOOD_FILE],
    "normal_convention": "gl",
    "tileable": True,
    "overlay": None,
    "notes": "",
}


def manifest(*entries):
    return {"version": 1, "materials": list(entries)}


def entry(**changes):
    e = copy.deepcopy(GOOD_ENTRY)
    e.update(changes)
    return e


def test_good_entry_passes():
    assert materials.validate(manifest(GOOD_ENTRY)) == [], materials.validate(manifest(GOOD_ENTRY))


def test_non_cc0_licence_fails():
    errors = materials.validate(manifest(entry(licence="CC-BY-4.0")))
    assert errors, "a CC-BY licence must fail"
    assert any("licence" in e for e in errors), errors


def test_missing_md5_fails():
    f = dict(GOOD_FILE)
    del f["md5"]
    errors = materials.validate(manifest(entry(files=[f])))
    assert any("md5" in e for e in errors), errors


def test_bad_md5_fails():
    f = dict(GOOD_FILE, md5="XYZ")
    errors = materials.validate(manifest(entry(files=[f])))
    assert any("md5" in e for e in errors), errors


def test_duplicate_name_fails():
    errors = materials.validate(manifest(GOOD_ENTRY, copy.deepcopy(GOOD_ENTRY)))
    assert any("duplicate" in e for e in errors), errors


def test_unknown_source_fails():
    errors = materials.validate(manifest(entry(source="texturehaven")))
    assert any("unknown source" in e for e in errors), errors


def test_checked_source_needs_licence_checked():
    errors = materials.validate(manifest(entry(source="cgbookcase")))
    assert any("licence_checked" in e for e in errors), errors
    ok = entry(
        source="cgbookcase",
        licence_checked={"url": "https://cgbookcase.com/terms", "date": "2026-12-01"},
    )
    assert materials.validate(manifest(ok)) == [], materials.validate(manifest(ok))


def test_own_has_no_files():
    own = entry(name="glass_tint", source="own", files=[])
    assert materials.validate(manifest(own)) == [], materials.validate(manifest(own))
    errors = materials.validate(manifest(entry(name="glass_tint", source="own")))
    assert any("own" in e for e in errors), errors


def test_bad_name_fails():
    errors = materials.validate(manifest(entry(name="Granite Stone")))
    assert any("name" in e for e in errors), errors


def test_bad_normal_convention_fails():
    errors = materials.validate(manifest(entry(normal_convention="opengl")))
    assert any("normal_convention" in e for e in errors), errors


def test_bad_bytes_fails():
    for bad in (-1, "1024", True, 1.5):
        f = dict(GOOD_FILE, bytes=bad)
        errors = materials.validate(manifest(entry(files=[f])))
        assert any("bytes" in e for e in errors), (bad, errors)


def test_missing_field_fails():
    e = entry()
    del e["notes"]
    errors = materials.validate(manifest(e))
    assert any("notes" in x for x in errors), errors


def test_bad_version_fails():
    errors = materials.validate({"version": 2, "materials": []})
    assert any("version" in e for e in errors), errors
    errors = materials.validate({"version": True, "materials": []})
    assert any("version" in e for e in errors), errors


def test_empty_manifest_passes():
    assert materials.validate(manifest()) == [], materials.validate(manifest())


def test_roughness_mean_field_is_optional_and_checked():
    ok = entry(roughness_mean=0.92)
    assert materials.validate(manifest(ok)) == [], materials.validate(manifest(ok))
    assert materials.validate(manifest(entry(roughness_mean=1))) == []
    for bad in (0, -0.1, 1.5, float("nan"), float("inf"), True, "0.5", None):
        errors = materials.validate(manifest(entry(roughness_mean=bad)))
        assert any("roughness_mean" in e for e in errors), (bad, errors)


def test_repo_manifest_passes():
    path = materials.MANIFEST
    data = materials.load(path)
    errors = materials.validate(data)
    assert errors == [], errors


def test_write_round_trip():
    m = manifest(GOOD_ENTRY)
    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, "sources.json")
        materials.write(path, m)
        with open(path, encoding="utf-8") as f:
            text = f.read()
        assert text.endswith("}\n") and not text.endswith("}\n\n"), repr(text[-20:])
        assert text == json.dumps(m, sort_keys=True, indent=2) + "\n"
        assert materials.load(path) == m


def test_write_refuses_invalid():
    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, "sources.json")
        try:
            materials.write(path, manifest(entry(licence="CC-BY-4.0")))
        except ValueError:
            pass
        else:
            raise AssertionError("write() must refuse an invalid manifest")
        assert not os.path.exists(path), "nothing may be written for an invalid manifest"


CANNED_API = {
    "foundAssets": [
        {
            "assetId": "Granite001",
            "downloadFolders": {
                "default": {
                    "downloadFiletypeCategories": {
                        "zip": {
                            "downloads": [
                                {
                                    "downloadLink": "https://ambientcg.com/get?file=Granite001_1K-JPG.zip",
                                    "fileName": "Granite001_1K-JPG.zip",
                                    "size": 2000000,
                                    "attribute": "1K-JPG",
                                },
                                {
                                    "downloadLink": "https://ambientcg.com/get?file=Granite001_4K-PNG.zip",
                                    "fileName": "Granite001_4K-PNG.zip",
                                    "size": 123456789,
                                    "attribute": "4K-PNG",
                                },
                            ]
                        }
                    }
                }
            },
        }
    ]
}


def test_resolve_picks_attribute():
    url, size = fetch_materials.resolve_ambientcg(copy.deepcopy(CANNED_API), "4K-PNG")
    assert url == "https://ambientcg.com/get?file=Granite001_4K-PNG.zip", url
    assert size == 123456789, size
    url, size = fetch_materials.resolve_ambientcg(copy.deepcopy(CANNED_API), "1K-JPG")
    assert url.endswith("Granite001_1K-JPG.zip") and size == 2000000, (url, size)


def test_resolve_unknown_attribute_fails():
    try:
        fetch_materials.resolve_ambientcg(copy.deepcopy(CANNED_API), "8K-PNG")
    except ValueError as e:
        assert "1K-JPG" in str(e), str(e)
    else:
        raise AssertionError("an attribute the answer lacks must be refused")


def test_resolve_refuses_non_cc0_licence():
    for where in ("asset", "answer"):
        api = copy.deepcopy(CANNED_API)
        target = api["foundAssets"][0] if where == "asset" else api
        target["license"] = "CC-BY-4.0"
        try:
            fetch_materials.resolve_ambientcg(api, "4K-PNG")
        except ValueError as e:
            assert "CC0" in str(e), str(e)
        else:
            raise AssertionError(f"a CC-BY licence in the {where} must be refused")
    api = copy.deepcopy(CANNED_API)
    api["foundAssets"][0]["licence"] = "CC0 1.0 Universal"
    url, _ = fetch_materials.resolve_ambientcg(api, "4K-PNG")
    assert url.endswith("Granite001_4K-PNG.zip"), url


def test_resolve_refuses_foreign_host():
    api = copy.deepcopy(CANNED_API)
    api["foundAssets"][0]["downloadFolders"]["default"]["downloadFiletypeCategories"]["zip"]["downloads"][1]["downloadLink"] = "http://example.com/x.zip"
    try:
        fetch_materials.resolve_ambientcg(api, "4K-PNG")
    except ValueError:
        pass
    else:
        raise AssertionError("a link that is not https ambientCG must be refused")


def test_file_name_from_query():
    assert fetch_materials.file_name("https://ambientcg.com/get?file=Granite001_2K-PNG.zip") == "Granite001_2K-PNG.zip"
    assert fetch_materials.file_name("https://ambientcg.com/download/Example.zip") == "Example.zip"


def test_dry_run_plans_path():
    entry_get = entry(files=[dict(GOOD_FILE, url="https://ambientcg.com/get?file=Granite001_2K-PNG.zip")])
    with tempfile.TemporaryDirectory() as d:
        mpath = os.path.join(d, "sources.json")
        materials.write(mpath, manifest(entry_get))
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = fetch_materials.main(["--manifest", mpath, "--out", d, "--dry-run"])
        assert code == 0, code
        want = os.path.join(d, "granite", "Granite001_2K-PNG.zip")
        assert out.getvalue() == (
            f"granite: https://ambientcg.com/get?file=Granite001_2K-PNG.zip -> {want} (1024 bytes)\n"
        ), repr(out.getvalue())
        assert not os.path.exists(os.path.join(d, "granite")), "dry run must write nothing"


def test_dry_run_empty_manifest():
    with tempfile.TemporaryDirectory() as d:
        mpath = os.path.join(d, "sources.json")
        materials.write(mpath, manifest())
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = fetch_materials.main(["--manifest", mpath, "--out", d, "--dry-run"])
        assert code == 0 and out.getvalue() == "nothing to fetch\n", (code, out.getvalue())


def test_check_md5_rejects_wrong():
    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, "blob.zip")
        with open(path, "wb") as f:
            f.write(b"hello")
        assert fetch_materials.check_md5(path, "5d41402abc4b2a76b9719d911017c592")
        assert not fetch_materials.check_md5(path, "0" * 32)


PH_BASE = "https://dl.polyhaven.org/file/ph-assets/Textures"
CANNED_POLYHAVEN_FILES = {
    "Diffuse": {
        "1k": {
            "jpg": {
                "size": 300000,
                "url": f"{PH_BASE}/jpg/1k/rock_wall/rock_wall_diff_1k.jpg",
                "md5": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            },
            "png": {
                "size": 1200000,
                "url": f"{PH_BASE}/png/1k/rock_wall/rock_wall_diff_1k.png",
                "md5": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            },
        },
        "2k": {
            "png": {
                "size": 4800000,
                "url": f"{PH_BASE}/png/2k/rock_wall/rock_wall_diff_2k.png",
                "md5": "cccccccccccccccccccccccccccccccc",
            },
        },
    },
    "nor_gl": {
        "1k": {
            "png": {
                "size": 2500000,
                "url": f"{PH_BASE}/png/1k/rock_wall/rock_wall_nor_gl_1k.png",
                "md5": "dddddddddddddddddddddddddddddddd",
            },
        },
    },
    "Rough": {
        "1k": {
            "jpg": {
                "size": 90000,
                "url": f"{PH_BASE}/jpg/1k/rock_wall/rock_wall_rough_1k.jpg",
                "md5": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
            },
        },
    },
    "blend": {"url": "https://dl.polyhaven.org/file/ph-assets/Models/rock_wall.blend"},
}


def test_polyhaven_resolve_picks_url():
    url, size, md5 = fetch_materials.resolve_polyhaven(
        copy.deepcopy(CANNED_POLYHAVEN_FILES), "nor_gl", "1k", "png")
    assert url == f"{PH_BASE}/png/1k/rock_wall/rock_wall_nor_gl_1k.png", url
    assert size == 2500000, size
    assert md5 == "d" * 32, md5
    url, size, md5 = fetch_materials.resolve_polyhaven(
        copy.deepcopy(CANNED_POLYHAVEN_FILES), "Diffuse", "2k", "png")
    assert url.endswith("rock_wall_diff_2k.png") and size == 4800000, (url, size)
    assert md5 == "c" * 32, md5


def test_polyhaven_resolve_refuses_foreign_host():
    for bad in (
        "http://dl.polyhaven.org/file/ph-assets/Textures/png/1k/x.png",
        "https://evil.example.com/dl.polyhaven.org/x.png",
        "https://dl.polyhaven.org.evil.example.com/x.png",
        "https://user@dl.polyhaven.org/x.png",
        "https://dl.polyhaven.org:8443/x.png",
        "https://polyhaven.com/x.png",
    ):
        api = copy.deepcopy(CANNED_POLYHAVEN_FILES)
        api["nor_gl"]["1k"]["png"]["url"] = bad
        try:
            fetch_materials.resolve_polyhaven(api, "nor_gl", "1k", "png")
        except ValueError:
            pass
        else:
            raise AssertionError(f"a link from {bad!r} must be refused")


def test_polyhaven_missing_res_raises():
    try:
        fetch_materials.resolve_polyhaven(
            copy.deepcopy(CANNED_POLYHAVEN_FILES), "Diffuse", "8k", "png")
    except ValueError as e:
        assert "Diffuse 1k/jpg" in str(e) and "Diffuse 2k/png" in str(e), str(e)
    else:
        raise AssertionError("a resolution the answer lacks must be refused")
    try:
        fetch_materials.resolve_polyhaven(
            copy.deepcopy(CANNED_POLYHAVEN_FILES), "Diffuse", "1k", "exr")
    except ValueError as e:
        assert "exr" in str(e), str(e)
    else:
        raise AssertionError("a format the answer lacks must be refused")
    try:
        fetch_materials.resolve_polyhaven(
            copy.deepcopy(CANNED_POLYHAVEN_FILES), "AO", "1k", "png")
    except ValueError as e:
        assert "AO" in str(e) and "nor_gl 1k/png" in str(e), str(e)
    else:
        raise AssertionError("a map the answer lacks must be refused")
    try:
        fetch_materials.resolve_polyhaven(
            copy.deepcopy(CANNED_POLYHAVEN_FILES), "blend", "1k", "png")
    except ValueError:
        pass
    else:
        raise AssertionError("an unknown map key must be refused")


def test_polyhaven_metres():
    assert fetch_materials.polyhaven_metres({"dimensions": [2000, 2000]}) == 2.0
    assert fetch_materials.polyhaven_metres({"dimensions": [500.0, 250]}) == 0.5
    for bad in (
        {},
        {"dimensions": []},
        {"dimensions": [0, 0]},
        {"dimensions": [-5, 5]},
        {"dimensions": ["2000", 2000]},
        {"dimensions": [True, 2000]},
        {"dimensions": [float("nan"), 2000]},
        {"dimensions": None},
    ):
        assert fetch_materials.polyhaven_metres(bad) is None, bad
    assert fetch_materials.polyhaven_metres(None) is None


def test_polyhaven_dry_run_plans_path():
    url = f"{PH_BASE}/png/1k/rock_wall/rock_wall_nor_gl_1k.png"
    ph = entry(name="rock_wall", source="polyhaven", asset_id="rock_wall",
               licence_url="https://polyhaven.com/a/rock_wall",
               files=[dict(GOOD_FILE, url=url)])
    with tempfile.TemporaryDirectory() as d:
        mpath = os.path.join(d, "sources.json")
        materials.write(mpath, manifest(ph))
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = fetch_materials.main(["--manifest", mpath, "--out", d, "--dry-run"])
        assert code == 0, code
        want = os.path.join(d, "rock_wall", "rock_wall_nor_gl_1k.png")
        assert out.getvalue() == f"rock_wall: {url} -> {want} (1024 bytes)\n", repr(out.getvalue())
        assert not os.path.exists(os.path.join(d, "rock_wall")), "dry run must write nothing"


def test_polyhaven_plan_refuses_non_cc0():
    ph = entry(name="rock_wall", source="polyhaven", licence="CC-BY-4.0")
    try:
        fetch_materials.plan(manifest(ph), "/tmp/x")
    except ValueError as e:
        assert "CC0-1.0" in str(e), str(e)
    else:
        raise AssertionError("a non-CC0 polyhaven material must not be planned")


def test_bytes_ceiling_and_fetched_zero_fail():
    fetched_zero = materials.validate(manifest(entry(files=[dict(GOOD_FILE, bytes=0)])))
    assert any("above 0" in e for e in fetched_zero), fetched_zero
    over = materials.validate(manifest(entry(files=[dict(GOOD_FILE, bytes=materials.MAX_BYTES + 1)])))
    assert any("bytes" in e for e in over), over
    at_cap = materials.validate(manifest(entry(files=[dict(GOOD_FILE, bytes=materials.MAX_BYTES)])))
    assert at_cap == [], at_cap
    manual = entry(source="cgbookcase", licence_checked={"url": "https://cgbookcase.com/terms", "date": "2026-12-01"},
                   files=[dict(GOOD_FILE, bytes=0)])
    assert materials.validate(manifest(manual)) == [], materials.validate(manifest(manual))


def test_regexes_refuse_trailing_newline():
    errors = materials.validate(manifest(entry(name="granite\n")))
    assert any("name" in e for e in errors), errors
    errors = materials.validate(manifest(entry(files=[dict(GOOD_FILE, md5=GOOD_FILE["md5"] + "\n")])))
    assert any("md5" in e for e in errors), errors


def test_non_string_source_is_reported_not_crashing():
    errors = materials.validate(manifest(entry(source=["ambientcg"])))
    assert any("unknown source" in e for e in errors), errors
    errors = materials.validate(manifest(entry(source={"x": 1})))
    assert any("unknown source" in e for e in errors), errors


def test_ambientcg_subdomain_refused():
    api = copy.deepcopy(CANNED_API)
    api["foundAssets"][0]["downloadFolders"]["default"]["downloadFiletypeCategories"]["zip"]["downloads"][1]["downloadLink"] = "https://cdn.ambientcg.com/x.zip"
    try:
        fetch_materials.resolve_ambientcg(api, "4K-PNG")
    except ValueError:
        pass
    else:
        raise AssertionError("a subdomain of ambientcg.com is not ambientcg.com and must be refused")


def test_plan_pins_source_host_and_scheme():
    good = [
        ("ambientcg", "https://ambientcg.com/get?file=Granite001_2K-PNG.zip"),
        ("polyhaven", "https://dl.polyhaven.org/file/ph-assets/Textures/png/1k/x/x_nor_gl_1k.png"),
    ]
    for source, url in good:
        jobs, _ = fetch_materials.plan(manifest(entry(source=source, files=[dict(GOOD_FILE, url=url)])), "/tmp/x")
        assert len(jobs) == 1 and jobs[0]["url"] == url, jobs
    bad = [
        ("ambientcg", "http://ambientcg.com/get?file=x.zip"),
        ("ambientcg", "file:///etc/passwd"),
        ("ambientcg", "https://evil.example.com/x.zip"),
        ("ambientcg", "https://ambientcg.com.evil.example.com/x.zip"),
        ("ambientcg", "https://cdn.ambientcg.com/x.zip"),
        ("ambientcg", "https://user@ambientcg.com/x.zip"),
        ("ambientcg", "https://ambientcg.com:444/x.zip"),
        ("polyhaven", "http://dl.polyhaven.org/x.png"),
        ("polyhaven", "https://polyhaven.com/x.png"),
        ("polyhaven", "https://dl.polyhaven.org.evil.example.com/x.png"),
    ]
    for source, url in bad:
        try:
            fetch_materials.plan(manifest(entry(source=source, files=[dict(GOOD_FILE, url=url)])), "/tmp/x")
        except ValueError:
            pass
        else:
            raise AssertionError(f"plan must refuse {source} link {url!r}")


def test_plan_refuses_duplicate_file_names():
    f1 = dict(GOOD_FILE, url="https://ambientcg.com/get?file=a.zip")
    f2 = dict(GOOD_FILE, url="https://ambientcg.com/download/a.zip")
    try:
        fetch_materials.plan(manifest(entry(files=[f1, f2])), "/tmp/x")
    except ValueError as e:
        assert "a.zip" in str(e), str(e)
    else:
        raise AssertionError("two files with one name must not be planned")


def test_redirect_handler_allows_only_listed_hosts():
    req = urllib.request.Request("https://ambientcg.com/get?file=x.zip")
    handler = fetch_materials.PinnedRedirects(fetch_materials.REDIRECT_HOSTS["ambientcg"])
    ok = handler.redirect_request(req, None, 302, "Found", {}, "https://acg-download.struffelproductions.com/file/x.zip")
    assert ok is not None and ok.full_url == "https://acg-download.struffelproductions.com/file/x.zip", ok
    for bad in (
        "http://acg-download.struffelproductions.com/file/x.zip",
        "https://acg-download.struffelproductions.com.evil.example.com/x.zip",
        "https://evil.example.com/x.zip",
        "file:///etc/passwd",
    ):
        try:
            handler.redirect_request(req, None, 302, "Found", {}, bad)
        except fetch_materials.DownloadError:
            pass
        else:
            raise AssertionError(f"a redirect to {bad!r} must be refused")
    poly = fetch_materials.PinnedRedirects(fetch_materials.REDIRECT_HOSTS["polyhaven"])
    try:
        poly.redirect_request(req, None, 302, "Found", {}, "https://acg-download.struffelproductions.com/file/x.zip")
    except fetch_materials.DownloadError:
        pass
    else:
        raise AssertionError("polyhaven downloads must not redirect to ambientCG's host")


def test_opener_carries_the_redirect_check():
    opener = fetch_materials._opener(fetch_materials.REDIRECT_HOSTS["ambientcg"])
    kinds = [type(h) for h in opener.handlers]
    assert fetch_materials.PinnedRedirects in kinds, kinds
    assert urllib.request.HTTPRedirectHandler not in kinds, kinds


class FakeResponse:
    def __init__(self, body):
        self._body = io.BytesIO(body)

    def read(self, n=-1):
        return self._body.read(n)

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


class FakeOpener:
    """Stands in for the network: returns a fixed body and records the URLs asked for."""

    def __init__(self, body):
        self.body = body
        self.urls = []

    def open(self, req, timeout=None):
        self.urls.append(req.full_url)
        return FakeResponse(self.body)


@contextlib.contextmanager
def fake_network(body):
    """Replace the opener with a FakeOpener for the duration of the block. Yields it."""
    fake = FakeOpener(body)
    saved = fetch_materials._opener
    fetch_materials._opener = lambda hosts: fake
    try:
        yield fake
    finally:
        fetch_materials._opener = saved


HELLO_MD5 = "5d41402abc4b2a76b9719d911017c592"  # md5 of b"hello"


def test_download_refuses_bad_limit_and_url_without_network():
    with fake_network(b"hello") as fake, tempfile.TemporaryDirectory() as d:
        part = os.path.join(d, "x.part")
        for bad in (0, -1, True, materials.MAX_BYTES + 1, None):
            try:
                fetch_materials.download("https://ambientcg.com/get?file=x.zip", part, bad, "ambientcg")
            except fetch_materials.DownloadError:
                pass
            else:
                raise AssertionError(f"size limit {bad!r} must be refused")
        try:
            fetch_materials.download("http://evil.example.com/x.zip", part, 5, "ambientcg")
        except fetch_materials.DownloadError:
            pass
        else:
            raise AssertionError("a non-pinned URL must be refused by download()")
        assert fake.urls == [], fake.urls


def test_fetch_one_renames_good_file():
    with tempfile.TemporaryDirectory() as d, fake_network(b"hello") as fake:
        dest = Path(d) / "granite" / "x.zip"
        job = {"name": "granite", "source": "ambientcg", "url": "https://ambientcg.com/get?file=x.zip",
               "dest": dest, "md5": HELLO_MD5, "bytes": 5}
        assert fetch_materials.fetch_one(job) == "got"
        assert dest.read_bytes() == b"hello"
        assert not dest.with_name("x.zip.part").exists(), "no .part may be left behind"
        assert fake.urls == [job["url"]], fake.urls


def test_fetch_one_md5_mismatch_leaves_nothing():
    with tempfile.TemporaryDirectory() as d, fake_network(b"hello"):
        dest = Path(d) / "granite" / "x.zip"
        job = {"name": "granite", "source": "ambientcg", "url": "https://ambientcg.com/get?file=x.zip",
               "dest": dest, "md5": "0" * 32, "bytes": 5}
        try:
            fetch_materials.fetch_one(job)
        except fetch_materials.DownloadError:
            pass
        else:
            raise AssertionError("an md5 mismatch must raise DownloadError")
        assert not dest.exists(), "no destination may be written on md5 mismatch"
        assert not dest.with_name("x.zip.part").exists(), "no .part may be left behind"


def test_fetch_one_over_cap_raises():
    with tempfile.TemporaryDirectory() as d, fake_network(b"hello world"):
        dest = Path(d) / "granite" / "x.zip"
        job = {"name": "granite", "source": "ambientcg", "url": "https://ambientcg.com/get?file=x.zip",
               "dest": dest, "md5": HELLO_MD5, "bytes": 5}
        try:
            fetch_materials.fetch_one(job)
        except fetch_materials.DownloadError as e:
            assert "more than" in str(e), str(e)
        else:
            raise AssertionError("a body over the manifest's bytes must raise DownloadError")
        assert not dest.exists() and not dest.with_name("x.zip.part").exists()


def test_fetch_one_short_body_raises():
    with tempfile.TemporaryDirectory() as d, fake_network(b"hi"):
        dest = Path(d) / "granite" / "x.zip"
        job = {"name": "granite", "source": "ambientcg", "url": "https://ambientcg.com/get?file=x.zip",
               "dest": dest, "md5": HELLO_MD5, "bytes": 5}
        try:
            fetch_materials.fetch_one(job)
        except fetch_materials.DownloadError as e:
            assert "bytes" in str(e), str(e)
        else:
            raise AssertionError("a body shorter than the manifest's bytes must raise DownloadError")
        assert not dest.exists()


def test_fetch_one_keeps_file_already_present():
    with tempfile.TemporaryDirectory() as d, fake_network(b"WRONG") as fake:
        dest = Path(d) / "granite" / "x.zip"
        dest.parent.mkdir(parents=True)
        dest.write_bytes(b"hello")
        job = {"name": "granite", "source": "ambientcg", "url": "https://ambientcg.com/get?file=x.zip",
               "dest": dest, "md5": HELLO_MD5, "bytes": 5}
        assert fetch_materials.fetch_one(job) == "have"
        assert fake.urls == [], "a file already present must not be downloaded again"


# ---------------------------------------------------------------- build_materials.py


def _png_bytes(arr):
    buf = io.BytesIO()
    Image.fromarray(arr).save(buf, format="PNG")
    return buf.getvalue()


def _gl_normal(size):
    """A gently domed normal map (gl, as bytes), unit length before quantising."""
    yy, xx = np.mgrid[0:size, 0:size].astype(float)
    nx = 0.3 * np.sin(xx / size * 2 * np.pi * 2)
    ny = 0.3 * np.cos(yy / size * 2 * np.pi * 3)
    nz = np.sqrt(1 - nx * nx - ny * ny)
    return np.round((np.stack([nx, ny, nz], axis=-1) * 0.5 + 0.5) * 255).astype(np.uint8)


def _decode_normal(path):
    return np.asarray(Image.open(path).convert("RGB"), dtype=np.float64) / 255 * 2 - 1


def _noise_rgb(size, seed=3):
    return (np.random.default_rng(seed).random((size, size, 3)) * 255).astype(np.uint8)


def _tileable_rgb(size):
    """A colour tile that repeats: one full sine period across each axis."""
    xx = np.arange(size) / size
    yy = np.arange(size) / size
    r = 0.5 + 0.25 * np.sin(2 * np.pi * xx)[None, :] + 0.25 * np.cos(2 * np.pi * yy)[:, None]
    rgb = np.stack([r, r * 0.8, r * 0.6], axis=-1)
    return np.round(rgb * 255).astype(np.uint8)


def _ramp_rgb(size):
    """A colour tile that does not repeat: dark on the left, bright on the right."""
    ramp = np.tile(np.linspace(0, 255, size), (size, 1))
    return np.stack([ramp, ramp, ramp], axis=-1).astype(np.uint8)


def test_maps_from_zip_writes_all_sizes():
    with tempfile.TemporaryDirectory() as d:
        src = Path(d) / "src" / "granite"
        src.mkdir(parents=True)
        with zipfile.ZipFile(src / "Granite001_1K-JPG.zip", "w") as z:
            z.writestr("Granite001_1K-JPG_Color.png", _png_bytes(_noise_rgb(256)))
            z.writestr("Granite001_1K-JPG_NormalGL.png", _png_bytes(_gl_normal(256)))
            z.writestr("Granite001_1K-JPG_Displacement.png", _png_bytes(_noise_rgb(256, 4)[..., 0]))
            z.writestr("Granite001_1K-JPG_Roughness.png", _png_bytes(_noise_rgb(256, 5)[..., 0]))
            z.writestr("Granite001_1K-JPG_Emission.png", _png_bytes(_noise_rgb(256, 6)))
        out = Path(d) / "out"
        with contextlib.redirect_stderr(io.StringIO()):
            report = build_materials.maps("granite", Path(d) / "src", out)
        assert report["notes"] == [], report["notes"]
        for size in build_materials.SIZES:
            folder = out / "granite" / str(size)
            for f in ("colour", "normal", "height", "rough", "glow"):
                path = folder / f"{f}.png"
                assert path.exists(), path
                assert Image.open(path).size == (size, size), (path, Image.open(path).size)


def test_glow_mask_full_is_white_at_every_size():
    with tempfile.TemporaryDirectory() as d:
        src = Path(d) / "src" / "lamp"
        src.mkdir(parents=True)
        (src / "lamp_diff_1k.png").write_bytes(_png_bytes(_noise_rgb(256)))
        out = Path(d) / "out"
        with contextlib.redirect_stderr(io.StringIO()):
            build_materials.maps("lamp", Path(d) / "src", out, sizes=(256, 128), glow_mask="full")
        for size in (256, 128):
            glow = np.asarray(Image.open(out / "lamp" / str(size) / "glow.png").convert("RGB"))
            assert glow.shape == (size, size, 3), glow.shape
            assert (glow == 255).all(), (size, np.unique(glow))


def test_glow_mask_bright_lights_the_brightest_and_is_byte_stable():
    with tempfile.TemporaryDirectory() as d:
        src = Path(d) / "src" / "ice"
        src.mkdir(parents=True)
        (src / "ice_diff_1k.png").write_bytes(_png_bytes(_noise_rgb(256)))
        runs = []
        for run in ("a", "b"):
            out = Path(d) / f"out_{run}"
            with contextlib.redirect_stderr(io.StringIO()):
                build_materials.maps("ice", Path(d) / "src", out, sizes=(256, 128), glow_mask="bright")
            runs.append(out)
        for size in (256, 128):
            a = (runs[0] / "ice" / str(size) / "glow.png").read_bytes()
            b = (runs[1] / "ice" / str(size) / "glow.png").read_bytes()
            assert a == b, f"glow.png at {size} differs between two builds"
        # Between the 70th and 90th percentile the mask ramps, so about 30% of pixels are lit at all
        # and about 10% are fully lit. Checked on the largest size, where the ramp was set.
        rgb = np.asarray(Image.open(runs[0] / "ice" / "256" / "glow.png").convert("RGB"))
        # The mask is grey: the three channels are equal.
        assert (rgb[..., 0] == rgb[..., 1]).all() and (rgb[..., 1] == rgb[..., 2]).all()
        lit = (rgb[..., 0] > 0).mean()
        full = (rgb[..., 0] == 255).mean()
        assert 0.25 <= lit <= 0.35, lit
        assert 0.05 <= full <= 0.15, full


def test_emission_map_wins_over_glow_mask():
    with tempfile.TemporaryDirectory() as d:
        src = Path(d) / "src" / "magma"
        src.mkdir(parents=True)
        (src / "magma_diff_1k.png").write_bytes(_png_bytes(_noise_rgb(256)))
        emission = _noise_rgb(256, 6)
        (src / "magma_emission.png").write_bytes(_png_bytes(emission))
        out = Path(d) / "out"
        with contextlib.redirect_stderr(io.StringIO()):
            build_materials.maps("magma", Path(d) / "src", out, sizes=(128,), glow_mask="full")
        glow = np.asarray(Image.open(out / "magma" / "128" / "glow.png").convert("RGB"))
        assert not (glow == 255).all(), "the emission map was replaced by the glow mask"


def test_glow_mask_bad_value_is_refused():
    errors = materials.validate(manifest(entry(glow_mask="half")))
    assert any("glow_mask" in e for e in errors), errors
    for good in ("full", "bright"):
        assert materials.validate(manifest(entry(glow_mask=good))) == [], good
    errors = materials.validate(manifest(entry(glow_mask=["full"])))
    assert any("glow_mask" in e for e in errors), errors
    with tempfile.TemporaryDirectory() as d:
        try:
            build_materials.maps("granite", Path(d), Path(d) / "out", sizes=(128,), glow_mask="half")
        except ValueError as e:
            assert "glow_mask" in str(e), str(e)
        else:
            raise AssertionError("maps() must refuse a glow_mask that is not full or bright")


def test_normals_are_unit_length():
    with tempfile.TemporaryDirectory() as d:
        src = Path(d) / "src" / "rock"
        src.mkdir(parents=True)
        (src / "rock_diff_1k.png").write_bytes(_png_bytes(_noise_rgb(256)))
        (src / "rock_nor_gl_1k.png").write_bytes(_png_bytes(_gl_normal(256)))
        out = Path(d) / "out"
        with contextlib.redirect_stderr(io.StringIO()):
            build_materials.maps("rock", Path(d) / "src", out, sizes=(1024, 128))
        for size in (1024, 128):
            n = _decode_normal(out / "rock" / str(size) / "normal.png")
            length = np.sqrt((n * n).sum(axis=-1))
            assert np.abs(length - 1).max() <= 0.02, (size, np.abs(length - 1).max())


def test_dx_normal_green_is_flipped_to_gl():
    with tempfile.TemporaryDirectory() as d:
        gl = _gl_normal(256)
        dx = gl.copy()
        dx[..., 1] = 255 - dx[..., 1]  # the same surface, with green pointing down
        for label, arr, file_name in (("gl", gl, "mat_nor_gl_1k.png"), ("dx", dx, "mat_nor_dx_1k.png")):
            src = Path(d) / label / "mat"
            src.mkdir(parents=True)
            (src / "mat_diff_1k.png").write_bytes(_png_bytes(_noise_rgb(256)))
            (src / file_name).write_bytes(_png_bytes(arr))
        with contextlib.redirect_stderr(io.StringIO()):
            build_materials.maps("mat", Path(d) / "gl", Path(d) / "out_gl", sizes=(128,))
            build_materials.maps("mat", Path(d) / "dx", Path(d) / "out_dx", sizes=(128,))
        g_gl = _decode_normal(Path(d) / "out_gl" / "mat" / "128" / "normal.png")[..., 1]
        g_dx = _decode_normal(Path(d) / "out_dx" / "mat" / "128" / "normal.png")[..., 1]
        # Without the flip the dx output would be the mirror image of the gl one (differences near 2).
        assert np.abs(g_gl - g_dx).max() <= 0.02, np.abs(g_gl - g_dx).max()


def test_missing_height_and_roughness_are_derived_and_reported():
    with tempfile.TemporaryDirectory() as d:
        src = Path(d) / "src" / "moss"
        src.mkdir(parents=True)
        (src / "moss_diff_1k.png").write_bytes(_png_bytes(_noise_rgb(256)))
        out = Path(d) / "out"
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            report = build_materials.maps("moss", Path(d) / "src", out, sizes=(128,))
        assert any("height derived" in n for n in report["notes"]), report["notes"]
        assert any("roughness 0.8 constant" in n for n in report["notes"]), report["notes"]
        rough = np.asarray(Image.open(out / "moss" / "128" / "rough.png"))
        assert (rough == round(0.8 * 255)).all()
        height = np.asarray(Image.open(out / "moss" / "128" / "height.png"))
        assert height.min() == 0 and height.max() == 255, (height.min(), height.max())


def test_tile_report_tells_a_tile_from_a_seam():
    with tempfile.TemporaryDirectory() as d:
        for name, rgb in (("tile", _tileable_rgb(256)), ("seam", _ramp_rgb(256))):
            src = Path(d) / "src" / name
            src.mkdir(parents=True)
            (src / f"{name}_diff_1k.png").write_bytes(_png_bytes(rgb))
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            good = build_materials.maps("tile", Path(d) / "src", Path(d) / "out", sizes=(256, 128))
            bad = build_materials.maps("seam", Path(d) / "src", Path(d) / "out", sizes=(256, 128))
        assert good["edge_diff"] < 0.02, good["edge_diff"]
        assert bad["edge_diff"] > 0.4, bad["edge_diff"]
        assert "warning: seam" in err.getvalue(), err.getvalue()
        assert "warning: tile" not in err.getvalue(), err.getvalue()


def _own_bytes(kind, seed):
    """Every PNG that own_maps writes for one kind and seed, keyed by its path under the out dir."""
    with tempfile.TemporaryDirectory() as d:
        build_materials.own_maps("stone", seed, kind, Path(d), sizes=(256, 128))
        return {p.relative_to(d).as_posix(): p.read_bytes() for p in sorted(Path(d).rglob("*.png"))}


def test_own_maps_are_byte_identical_for_a_seed():
    # Ore needs a built base to lay its vein over; test_ore_* cover it.
    for kind in (k for k in build_materials.OWN_KINDS if k != "ore"):
        first = _own_bytes(kind, 7)
        assert first and first == _own_bytes(kind, 7), kind
        # Four maps at each of two sizes; fire also has a glow map at each size.
        per_size = 5 if kind == "fire" else 4
        assert len(first) == 2 * per_size, (kind, sorted(first))


def test_special_own_kinds_build_at_128_and_are_byte_stable():
    # The three blocks whose art is build_blocks' own tiles: glass (alpha kept), water, fire (glow).
    seeds = {"glass": 141, "water": 191, "fire": 261}
    rough = {"glass": 13, "water": 10, "fire": 255}
    for kind, seed in seeds.items():
        runs = []
        for _ in range(2):
            with tempfile.TemporaryDirectory() as d:
                build_materials.own_maps("m", seed, kind, Path(d), sizes=(128,))
                files = {p.name: p.read_bytes() for p in sorted((Path(d) / "m" / "128").iterdir())}
                runs.append(files)
                with Image.open(Path(d) / "m" / "128" / "colour.png") as colour:
                    assert colour.size == (128, 128), colour.size
                    # Only glass keeps alpha, and its alpha is not all opaque.
                    assert colour.mode == ("RGBA" if kind == "glass" else "RGB"), (kind, colour.mode)
                if kind == "glass":
                    alpha = np.asarray(Image.open(Path(d) / "m" / "128" / "colour.png"))[..., 3]
                    assert alpha.min() < 255 and alpha.max() == 255, (alpha.min(), alpha.max())
                with Image.open(Path(d) / "m" / "128" / "rough.png") as rgh:
                    assert (np.asarray(rgh) == rough[kind]).all(), kind
                want = sorted(["colour.png", "height.png", "normal.png", "rough.png"]
                              + (["glow.png"] if kind == "fire" else []))
                assert sorted(files) == want, (kind, sorted(files))
        assert runs[0] == runs[1], kind
    # The repo's manifest lists each of them as an own entry with no files.
    by_name = {m["name"]: m for m in materials.load()["materials"]}
    for name in ("glass_clear", "water_clear", "fire_hearth"):
        assert by_name[name]["source"] == "own" and by_name[name]["files"] == [], name


def test_own_maps_seed_changes_the_result():
    with tempfile.TemporaryDirectory() as d:
        build_materials.own_maps("a", 1, "stone_noise", Path(d), sizes=(128,))
        build_materials.own_maps("b", 2, "stone_noise", Path(d), sizes=(128,))
        a = (Path(d) / "a" / "128" / "colour.png").read_bytes()
        b = (Path(d) / "b" / "128" / "colour.png").read_bytes()
        assert a != b


def test_own_normals_are_unit_length():
    with tempfile.TemporaryDirectory() as d:
        build_materials.own_maps("ore", 9, "ore_overlay", Path(d), sizes=(128,))
        n = _decode_normal(Path(d) / "ore" / "128" / "normal.png")
        length = np.sqrt((n * n).sum(axis=-1))
        assert np.abs(length - 1).max() <= 0.02, np.abs(length - 1).max()


def _write_base(base_dir, name, size):
    """A built stone at one size, as maps() leaves it. Its roughness is a flat 200, so a vein (which lowers
    the roughness) shows as exactly the pixels below 200."""
    folder = Path(base_dir) / name / str(size)
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "colour.png").write_bytes(_png_bytes(_noise_rgb(size)))
    (folder / "normal.png").write_bytes(_png_bytes(_gl_normal(size)))
    (folder / "height.png").write_bytes(_png_bytes(_noise_rgb(size, seed=5)[..., 0]))
    (folder / "rough.png").write_bytes(_png_bytes(np.full((size, size), 200, dtype=np.uint8)))


def test_ore_builds_from_a_fake_base_at_128_and_256():
    with tempfile.TemporaryDirectory() as d:
        base = Path(d) / "base"
        out = Path(d) / "out"
        for size in (128, 256):
            _write_base(base, "fake_stone", size)
        build_materials.own_maps("azurite_ore", 501, "ore", out, sizes=(128, 256),
                                 of="fake_stone", mineral=[40, 80, 200], base_dir=base)
        for size in (128, 256):
            folder = out / "azurite_ore" / str(size)
            assert sorted(p.name for p in folder.iterdir()) == [
                "colour.png", "height.png", "normal.png", "rough.png"], sorted(p.name for p in folder.iterdir())
            for name in ("colour.png", "normal.png", "height.png", "rough.png"):
                assert Image.open(folder / name).size == (size, size), (size, name)
            col = np.asarray(Image.open(folder / "colour.png").convert("RGB"), dtype=np.float64)
            before = np.asarray(Image.open(base / "fake_stone" / str(size) / "colour.png").convert("RGB"),
                                dtype=np.float64)
            changed = np.abs(col - before).sum(axis=-1) > 0
            assert changed.any(), size
            # Where the vein is, the colour leans to the mineral: its blue is up, its red down.
            assert (col[changed][:, 2] - col[changed][:, 0]).mean() > (before[changed][:, 2] - before[changed][:, 0]).mean(), size


def test_ore_normals_are_unit_length_tilt_in_the_vein_and_height_never_drops():
    # The combined normal is the base's tilted by the vein's slope, then renormalised; the height only rises.
    with tempfile.TemporaryDirectory() as d:
        base = Path(d) / "base"
        out = Path(d) / "out"
        for size in (128, 256):
            _write_base(base, "fake_stone", size)
        build_materials.own_maps("iron_ore", 501, "ore", out, sizes=(128, 256),
                                 of="fake_stone", mineral=[196, 160, 128], base_dir=base)
        for size in (128, 256):
            ore = out / "iron_ore" / str(size)
            base_folder = base / "fake_stone" / str(size)
            n = _decode_normal(ore / "normal.png")
            n0 = _decode_normal(base_folder / "normal.png")
            length = np.sqrt((n * n).sum(axis=-1))
            assert np.abs(length - 1).max() <= 0.02, (size, np.abs(length - 1).max())
            vein = np.asarray(Image.open(ore / "rough.png")) < 200
            assert vein.any(), size
            differs = np.abs(n - n0).max(axis=-1) > 0.01
            assert differs[vein].any(), (size, "no normal changed inside the vein")
            h = np.asarray(Image.open(ore / "height.png"), dtype=np.int32)
            h0 = np.asarray(Image.open(base_folder / "height.png"), dtype=np.int32)
            assert (h >= h0).all(), (size, int((h - h0).min()))
            assert (h > h0).any(), size


def test_ore_vein_covers_10_to_25_percent():
    with tempfile.TemporaryDirectory() as d:
        base = Path(d) / "base"
        out = Path(d) / "out"
        for size in (128, 256):
            _write_base(base, "fake_stone", size)
        build_materials.own_maps("coal_ore", 501, "ore", out, sizes=(128, 256),
                                 of="fake_stone", mineral=[28, 28, 30], base_dir=base)
        for size in (128, 256):
            rough = np.asarray(Image.open(out / "coal_ore" / str(size) / "rough.png"))
            cover = float((rough < 200).mean())
            assert 0.10 <= cover <= 0.25, (size, cover)
            # Glints: the vein's roughness is 40 per cent lower, 200 * 0.6 = 120.
            assert set(np.unique(rough).tolist()) == {120, 200}, (size, np.unique(rough))


def test_ore_is_byte_stable_and_the_seed_changes_it():
    with tempfile.TemporaryDirectory() as d:
        base = Path(d) / "base"
        _write_base(base, "fake_stone", 128)

        def run(seed, name):
            out = Path(d) / name
            build_materials.own_maps("iron_ore", seed, "ore", out, sizes=(128,),
                                     of="fake_stone", mineral=[196, 160, 128], base_dir=base)
            return {p.name: p.read_bytes() for p in sorted((out / "iron_ore" / "128").iterdir())}

        first = run(501, "a")
        assert first == run(501, "b"), "the same seed must give the same bytes"
        assert first["colour.png"] != run(502, "c")["colour.png"], "another seed must give another vein"


def test_ore_without_its_base_or_mineral_is_an_error():
    with tempfile.TemporaryDirectory() as d:
        try:
            build_materials.own_maps("coal_ore", 501, "ore", Path(d) / "out", sizes=(128,),
                                     of="absent_stone", mineral=[28, 28, 30], base_dir=Path(d) / "base")
        except ValueError as e:
            assert "build the base first" in str(e), str(e)
        else:
            raise AssertionError("an ore whose base is not built must be refused")
        try:
            build_materials.own_maps("coal_ore", 501, "ore", Path(d) / "out", sizes=(128,),
                                     of="absent_stone", base_dir=Path(d) / "base")
        except ValueError as e:
            assert "mineral" in str(e), str(e)
        else:
            raise AssertionError("an ore without a mineral colour must be refused")


def _ore_entry(name, **changes):
    return entry(**{"name": name, "source": "own", "asset_id": "own-ore-501", "files": [],
                    "normal_convention": "gl", **changes})


def test_own_ore_needs_of_and_mineral_together():
    stone = _ore_entry("stone_fake")
    ok = _ore_entry("coal_ore", of="stone_fake", mineral=[28, 28, 30])
    assert materials.validate(manifest(stone, ok)) == [], materials.validate(manifest(stone, ok))
    errors = materials.validate(manifest(stone, _ore_entry("coal_ore", of="stone_fake")))
    assert any("mineral" in e for e in errors), errors
    errors = materials.validate(manifest(stone, _ore_entry("coal_ore", of="nowhere", mineral=[28, 28, 30])))
    assert any("'of'" in e for e in errors), errors
    errors = materials.validate(manifest(stone, _ore_entry("coal_ore", of="stone_fake", mineral=[28, 28, 300])))
    assert any("mineral" in e for e in errors), errors
    errors = materials.validate(manifest(stone, entry(name="glass_tint", of="stone_fake")))
    assert any("own ore only" in e for e in errors), errors


def test_zip_member_with_a_path_is_refused():
    with tempfile.TemporaryDirectory() as d:
        src = Path(d) / "src" / "evil"
        src.mkdir(parents=True)
        with zipfile.ZipFile(src / "evil.zip", "w") as z:
            z.writestr("../x_Color.png", _png_bytes(_noise_rgb(64)))
        out = Path(d) / "out"
        try:
            build_materials.maps("evil", Path(d) / "src", out, sizes=(128,))
        except ValueError as e:
            assert "refusing" in str(e), str(e)
        else:
            raise AssertionError("a zip member named '../x_Color.png' must be refused")
        assert not (out / "evil").exists(), "nothing may be written for a refused zip"


def test_bad_material_name_is_refused():
    with tempfile.TemporaryDirectory() as d:
        try:
            build_materials.own_maps("../escape", 1, "tint", Path(d), sizes=(128,))
        except ValueError as e:
            assert "name" in str(e), str(e)
        else:
            raise AssertionError("a name with a path must be refused")
        assert not (Path(d).parent / "escape").exists()


def test_ambientcg_zip_with_both_normals_builds_from_gl():
    # The member list of a real ambientCG 1K-PNG zip (Rock030), with tiny synthetic images for the maps.
    base = "Rock030_1K-PNG"
    gl = _gl_normal(256)
    dx = gl.copy()
    dx[..., 1] = 255 - dx[..., 1]  # the same surface with green pointing down
    members = {
        f"{base}.usdc": b"not an image",
        f"{base}.blend": b"not an image",
        f"{base}.mtlx": b"<materialx/>",
        f"{base}.tres": b"[gd_resource]",
        "Rock030.png": _png_bytes(_noise_rgb(64, 8)),
        f"{base}_AmbientOcclusion.png": _png_bytes(_noise_rgb(256, 7)[..., 0]),
        f"{base}_Color.png": _png_bytes(_noise_rgb(256)),
        f"{base}_Displacement.png": _png_bytes(_noise_rgb(256, 4)[..., 0]),
        f"{base}_NormalDX.png": _png_bytes(dx),
        f"{base}_NormalGL.png": _png_bytes(gl),
        f"{base}_Roughness.png": _png_bytes(_noise_rgb(256, 5)[..., 0]),
    }
    gl_only = {k: v for k, v in members.items() if not k.endswith("_NormalDX.png")}
    with tempfile.TemporaryDirectory() as d:
        def write_zip(folder, contents):
            origin = Path(d) / folder
            (origin / "rock030").mkdir(parents=True)
            with zipfile.ZipFile(origin / "rock030" / f"{base}.zip", "w") as z:
                for member, data in contents.items():
                    z.writestr(member, data)
            return origin

        both = write_zip("both", members)
        only = write_zip("gl_only", gl_only)
        with contextlib.redirect_stderr(io.StringIO()):
            r_both = build_materials.maps("rock030", both, Path(d) / "out_both", sizes=(128,))
            r_gl = build_materials.maps("rock030", only, Path(d) / "out_gl", sizes=(128,))
        assert set(r_both["sources"]) == {"colour", "height", "rough", "normal"}, r_both["sources"]
        assert r_both["sources"]["normal"] == f"{base}.zip:{base}_NormalGL.png", r_both["sources"]
        assert len(r_both["notes"]) == 1 and "NormalDX" in r_both["notes"][0] and "not used" in r_both["notes"][0], r_both["notes"]
        assert r_gl["notes"] == [], r_gl["notes"]
        a = (Path(d) / "out_both" / "rock030" / "128" / "normal.png").read_bytes()
        b = (Path(d) / "out_gl" / "rock030" / "128" / "normal.png").read_bytes()
        assert a == b, "with both normals the GL map must be used, so the output matches a GL-only zip"


def test_16_bit_roughness_keeps_its_values():
    with tempfile.TemporaryDirectory() as d:
        src = Path(d) / "src" / "sixteen"
        src.mkdir(parents=True)
        (src / "sixteen_diff_1k.png").write_bytes(_png_bytes(_noise_rgb(256)))
        buf = io.BytesIO()
        Image.fromarray(np.full((256, 256), 32768, dtype=np.uint16)).save(buf, format="PNG")
        assert Image.open(io.BytesIO(buf.getvalue())).mode.startswith("I"), "the input must be a 16-bit file"
        (src / "sixteen_rough_1k.png").write_bytes(buf.getvalue())
        with contextlib.redirect_stderr(io.StringIO()):
            build_materials.maps("sixteen", Path(d) / "src", Path(d) / "out", sizes=(128,))
        r = np.asarray(Image.open(Path(d) / "out" / "sixteen" / "128" / "rough.png"), dtype=np.float64)
        # Half of 65535 is half of full scale: about 128 of 255, not clipped to 255.
        assert np.abs(r - 0.5 * 255).max() <= 1, (r.min(), r.max())


def _rough_source(d, name, rough=None):
    """A colour map and, when given, a roughness map (uint8 floats 0 to 1) in d/src/<name>."""
    src = Path(d) / "src" / name
    src.mkdir(parents=True)
    (src / f"{name}_diff_1k.png").write_bytes(_png_bytes(_noise_rgb(256)))
    if rough is not None:
        (src / f"{name}_rough_1k.png").write_bytes(_png_bytes(np.round(rough * 255).astype(np.uint8)))
    return Path(d) / "src"


def _mean_std(path):
    r = np.asarray(Image.open(path), dtype=np.float64) / 255
    return float(r.mean()), float(r.std())


def test_roughness_mean_sets_the_mean_and_keeps_detail():
    with tempfile.TemporaryDirectory() as d:
        # A roughness map with detail and a mean near 0.3.
        rough = np.random.default_rng(11).random((256, 256)) * 0.6
        src = _rough_source(d, "detailed", rough)
        for target in (0.8, 0.2):
            out = Path(d) / f"out_{target}"
            with contextlib.redirect_stderr(io.StringIO()):
                report = build_materials.maps("detailed", src, out, sizes=(256, 128), roughness_mean=target)
            assert report["roughness_mean"] == target, report["roughness_mean"]
            for size in (256, 128):
                mean, std = _mean_std(out / "detailed" / str(size) / "rough.png")
                assert abs(mean - target) <= 0.03, (target, size, mean)
                assert std > 0.01, (target, size, std)


def test_roughness_mean_sets_a_constant_when_there_is_no_map():
    with tempfile.TemporaryDirectory() as d:
        src = _rough_source(d, "plain")
        out = Path(d) / "out"
        with contextlib.redirect_stderr(io.StringIO()):
            build_materials.maps("plain", src, out, sizes=(128,), roughness_mean=0.3)
        mean, std = _mean_std(out / "plain" / "128" / "rough.png")
        assert abs(mean - 0.3) <= 0.03, mean
        # No detail to keep: every pixel is the same, up to float noise in the std.
        assert std < 1e-9, std


def test_no_roughness_mean_keeps_the_original_roughness():
    with tempfile.TemporaryDirectory() as d:
        rough = np.random.default_rng(12).random((256, 256)) * 0.6
        src = _rough_source(d, "kept", rough)
        out = Path(d) / "out"
        with contextlib.redirect_stderr(io.StringIO()):
            report = build_materials.maps("kept", src, out, sizes=(128,))
        assert report["roughness_mean"] is None
        mean, _ = _mean_std(out / "kept" / "128" / "rough.png")
        assert abs(mean - 0.3) <= 0.03, mean


def test_roughness_mean_bad_value_is_refused():
    with tempfile.TemporaryDirectory() as d:
        src = _rough_source(d, "bad")
        for bad in (0, -0.5, 1.2, float("nan"), float("inf"), True, "0.5"):
            out = Path(d) / "out"
            try:
                with contextlib.redirect_stderr(io.StringIO()):
                    build_materials.maps("bad", src, out, sizes=(128,), roughness_mean=bad)
            except ValueError as e:
                assert "roughness_mean" in str(e), str(e)
            else:
                raise AssertionError(f"maps() must refuse roughness_mean={bad!r}")
            assert not out.exists(), "nothing may be written for a refused value"


def test_map_of_another_size_is_refused():
    with tempfile.TemporaryDirectory() as d:
        src = Path(d) / "src" / "odd"
        src.mkdir(parents=True)
        (src / "odd_diff_1k.png").write_bytes(_png_bytes(_noise_rgb(256)))
        (src / "odd_nor_gl_1k.png").write_bytes(_png_bytes(_gl_normal(128)))
        try:
            with contextlib.redirect_stderr(io.StringIO()):
                build_materials.maps("odd", Path(d) / "src", Path(d) / "out", sizes=(128,))
        except ValueError as e:
            assert "odd_nor_gl_1k.png" in str(e) and "128 by 128" in str(e), str(e)
        else:
            raise AssertionError("a normal map of another size than the colour map must be refused")
        assert not (Path(d) / "out" / "odd").exists(), "nothing may be written for a refused map"


def test_main_reports_a_bad_zip_and_exits_1():
    with tempfile.TemporaryDirectory() as d:
        src = Path(d) / "src" / "broken"
        src.mkdir(parents=True)
        (src / "broken.zip").write_bytes(b"this is not a zip file")
        err = io.StringIO()
        with contextlib.redirect_stderr(err), contextlib.redirect_stdout(io.StringIO()):
            code = build_materials.main(["maps", "--name", "broken", "--originals", str(Path(d) / "src"),
                                         "--out", str(Path(d) / "out")])
        assert code == 1 and "error:" in err.getvalue(), (code, err.getvalue())


def test_main_refuses_a_decompression_bomb_with_exit_1():
    with tempfile.TemporaryDirectory() as d:
        src = Path(d) / "src" / "bomb"
        src.mkdir(parents=True)
        (src / "bomb_diff_1k.png").write_bytes(_png_bytes(_noise_rgb(64)))
        saved = Image.MAX_IMAGE_PIXELS
        Image.MAX_IMAGE_PIXELS = 1000  # 64 by 64 is over twice this, which Pillow refuses
        err = io.StringIO()
        try:
            with contextlib.redirect_stderr(err), contextlib.redirect_stdout(io.StringIO()):
                code = build_materials.main(["maps", "--name", "bomb", "--originals", str(Path(d) / "src"),
                                             "--out", str(Path(d) / "out")])
        finally:
            Image.MAX_IMAGE_PIXELS = saved
        assert code == 1 and "error:" in err.getvalue(), (code, err.getvalue())


def _steepness(path):
    n = _decode_normal(path)
    return float(np.sqrt(n[..., 0] ** 2 + n[..., 1] ** 2).mean())


def test_derived_normals_have_the_same_slope_at_each_size():
    sizes = (1024, 512, 128)
    with tempfile.TemporaryDirectory() as d:
        build_materials.own_maps("stone", 7, "stone_noise", Path(d), sizes=sizes)
        own = {s: _steepness(Path(d) / "stone" / str(s) / "normal.png") for s in sizes}
        src = Path(d) / "src" / "smooth"
        src.mkdir(parents=True)
        (src / "smooth_diff_1k.png").write_bytes(_png_bytes(_tileable_rgb(256)))
        with contextlib.redirect_stderr(io.StringIO()):
            build_materials.maps("smooth", Path(d) / "src", Path(d) / "out", sizes=sizes)
        derived = {s: _steepness(Path(d) / "out" / "smooth" / str(s) / "normal.png") for s in sizes}
    # The own noise is real detail only at 128 px, so 1024 keeps about 1.5 times the 128 slope (measured
    # 1.54); without the depth scaling it was about 8 times flatter. The smooth tile is nearly exact.
    for label, slopes in (("own", own), ("derived", derived)):
        assert max(slopes.values()) / min(slopes.values()) < 2.0, (label, slopes)


def _write_material_maps(maps_dir, name, glow=False):
    """Write a material's 128 px maps as build_materials.maps() would: colour, normal, height, rough
    (and glow). The colour is pure sRGB grey 128 for the grey test, so its average is known."""
    folder = Path(maps_dir) / name / "128"
    folder.mkdir(parents=True, exist_ok=True)
    grey = np.full((128, 128, 3), 128, dtype=np.uint8)
    (folder / "colour.png").write_bytes(_png_bytes(grey))
    (folder / "normal.png").write_bytes(_png_bytes(_gl_normal(128)))
    (folder / "height.png").write_bytes(_png_bytes(_noise_rgb(128)[..., 0]))
    (folder / "rough.png").write_bytes(_png_bytes(np.full((128, 128), 200, dtype=np.uint8)))
    if glow:
        (folder / "glow.png").write_bytes(_png_bytes(np.full((128, 128, 3), 255, dtype=np.uint8)))


def _own_entry(name):
    """A valid manifest entry for a material made from our own noise (no files to fetch)."""
    return entry(
        name=name,
        source="own",
        asset_id="own",
        licence_url="https://vox.fail",
        files=[],
        normal_convention="gl",
    )


def test_fallback_writes_four_files_and_is_byte_identical():
    with tempfile.TemporaryDirectory() as d:
        maps_dir = Path(d) / "maps"
        _write_material_maps(maps_dir, "fix_stone", glow=True)
        out_a = Path(d) / "a"
        out_b = Path(d) / "b"
        written_a = build_materials.fallback("fix_stone", maps_dir, out_a)
        written_b = build_materials.fallback("fix_stone", maps_dir, out_b)
        names = sorted(p.name for p in out_a.iterdir())
        assert names == [
            "fix_stone.colour.png",
            "fix_stone.glow.png",
            "fix_stone.height.png",
            "fix_stone.normal.png",
            "fix_stone.rough.png",
        ], names
        assert len(written_a) == len(written_b) == 5
        for p in out_a.iterdir():
            assert p.read_bytes() == (out_b / p.name).read_bytes(), p.name
            assert Image.open(p).size == (128, 128)


def test_fallback_without_glow_writes_four_and_refuses_wrong_size():
    with tempfile.TemporaryDirectory() as d:
        maps_dir = Path(d) / "maps"
        _write_material_maps(maps_dir, "plain")
        out = Path(d) / "out"
        build_materials.fallback("plain", maps_dir, out)
        assert sorted(p.name for p in out.iterdir()) == [
            "plain.colour.png", "plain.height.png", "plain.normal.png", "plain.rough.png",
        ]
        # A map at another size is refused, not copied: the engine's first frame expects 128 px.
        bad = maps_dir / "plain" / "128" / "rough.png"
        bad.write_bytes(_png_bytes(np.full((64, 64), 200, dtype=np.uint8)))
        try:
            build_materials.fallback("plain", maps_dir, out)
        except ValueError as e:
            assert "not 128" in str(e), e
        else:
            raise AssertionError("a 64 px rough map was accepted")


def test_index_rows_from_blocks_and_linear_average():
    with tempfile.TemporaryDirectory() as d:
        maps_dir = Path(d) / "maps"
        _write_material_maps(maps_dir, "fix_stone")
        _write_material_maps(maps_dir, "fix_glow", glow=True)
        man = manifest(_own_entry("fix_stone"), _own_entry("fix_glow"))
        blocks = {"blocks": [
            {"name": "stone", "top": "stone"},
            {"name": "lamp", "top": "lamp", "material": "fix_glow",
             "bump": 0.5, "relief": 0.4, "soak": 0.3, "metallic": 0.9, "glow": 2.0},
        ]}
        blocks_path = Path(d) / "blocks.json"
        blocks_path.write_text(json.dumps(blocks), encoding="utf-8")
        out = Path(d) / "materials.json"
        table = build_materials.index(man, blocks_path, maps_dir, out)

        rows = table["materials"]
        assert table["version"] == 1
        assert [r["layer"] for r in rows] == [0, 1], rows
        assert [r["name"] for r in rows] == ["fix_stone", "fix_glow"]
        # fix_stone is named by no block, so it has the defaults.
        assert rows[0]["bump"] == build_materials.DEFAULT_BUMP and rows[0]["glow"] == 0.0
        assert rows[0]["tint"] == [1.0, 1.0, 1.0]
        # glow_layer served only the old glow array, so the rows do not carry it.
        assert all("glow_layer" not in r for r in rows), rows
        # The serde defaults of BlockDef (crates/vox-world/src/blocks.rs): relief 0, not 1.
        assert rows[0]["relief"] == 0.0 and rows[0]["soak"] == 0.0 and rows[0]["metallic"] == 0.0
        # fix_glow's values come from the block whose material field names it.
        assert (rows[1]["bump"], rows[1]["relief"], rows[1]["soak"]) == (0.5, 0.4, 0.3)
        assert (rows[1]["metallic"], rows[1]["glow"]) == (0.9, 2.0)

        expected = ((128 / 255 + 0.055) / 1.055) ** 2.4
        assert abs(expected - 0.2159) < 0.0001, expected
        for c in rows[0]["average"]:
            assert abs(c - 0.2159) < 0.0005, rows[0]["average"]

        text = out.read_text(encoding="utf-8")
        assert text.endswith("}\n"), text[-20:]
        assert json.loads(text) == table
        assert text == json.dumps(table, sort_keys=True, indent=2) + "\n"


def _index_with_block(block):
    """Run index() for one material whose only block has the fields in `block`; returns that row."""
    with tempfile.TemporaryDirectory() as d:
        maps_dir = Path(d) / "maps"
        _write_material_maps(maps_dir, "fix_stone")
        blocks = {"blocks": [dict({"name": "a", "material": "fix_stone"}, **block)]}
        table = build_materials.index(manifest(_own_entry("fix_stone")), blocks, maps_dir, Path(d) / "m.json")
        return table["materials"][0]


def test_index_reads_a_block_tint():
    row = _index_with_block({"tint": [0.5, 0.25, 1]})
    assert row["tint"] == [0.5, 0.25, 1.0], row["tint"]


def test_index_refuses_bad_block_numbers_with_a_clear_error():
    bad_values = ("heavy", None, True, [0.5], float("nan"), float("inf"), 10 ** 400)
    for key in ("bump", "relief", "soak", "metallic", "glow"):
        for bad in bad_values:
            try:
                _index_with_block({key: bad})
            except ValueError as e:
                assert key in str(e) and "finite number" in str(e), str(e)
            else:
                raise AssertionError(f"{key}={bad!r} was accepted")


def test_index_refuses_bad_block_tints_with_a_clear_error():
    bad_tints = ("white", [1, 1], [1, 1, 1, 1], [1, "x", 1], [1, None, 1], [1, True, 1], [1, float("nan"), 1], {"r": 1})
    for bad in bad_tints:
        try:
            _index_with_block({"tint": bad})
        except ValueError as e:
            assert "tint" in str(e) and "three finite numbers" in str(e), str(e)
        else:
            raise AssertionError(f"tint {bad!r} was accepted")


def _index_with_blocks(blocks):
    """Run index() for one material fix_stone and the given blocks. Returns (its row, what was printed
    to stderr)."""
    with tempfile.TemporaryDirectory() as d:
        maps_dir = Path(d) / "maps"
        _write_material_maps(maps_dir, "fix_stone")
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            table = build_materials.index(manifest(_own_entry("fix_stone")), {"blocks": blocks}, maps_dir, Path(d) / "m.json")
        return table["materials"][0], err.getvalue()


def test_index_two_blocks_name_one_material_without_warning():
    same = {"bump": 0.5, "glow": 1.0, "tint": [0.5, 0.5, 0.5]}
    row, err = _index_with_blocks([dict({"name": "a", "material": "fix_stone"}, **same),
                                   dict({"name": "b", "top": "fix_stone"}, **same)])
    assert (row["bump"], row["glow"], row["tint"]) == (0.5, 1.0, [0.5, 0.5, 0.5]), row
    assert "warning" not in err, err


def test_index_takes_values_from_the_first_block_and_warns_on_disagreement():
    row, err = _index_with_blocks([
        {"name": "a", "side": "fix_stone", "bump": 0.5, "relief": 0.2},
        {"name": "b", "material": "fix_stone", "bump": 2.0, "relief": 0.2, "tint": [0.1, 0.2, 0.3]},
        {"name": "c", "side": "fix_stone", "bump": 0.7, "relief": 0.2},
    ])
    # The block whose own material it is decides (b), ahead of a and c, which only name it on a face.
    assert row["bump"] == 2.0 and row["relief"] == 0.2, row
    assert row["tint"] == [0.1, 0.2, 0.3], row
    assert "warning" in err and "'b'" in err and "bump" in err, err
    assert "relief" not in err, err


def test_index_among_face_only_blocks_the_first_decides():
    row, err = _index_with_blocks([
        {"name": "a", "side": "fix_stone", "bump": 0.5},
        {"name": "c", "top": "fix_stone", "bump": 0.7},
    ])
    assert row["bump"] == 0.5 and row["tint"] == [1.0, 1.0, 1.0], row
    assert "warning" in err and "'a'" in err and "'c'" in err, err


def test_index_a_face_that_names_a_material_counts_as_naming_it():
    for field in ("top", "side", "bottom", "side_covered"):
        row, err = _index_with_blocks([{"name": "grass", field: "fix_stone", "glow": 1.5},
                                       {"name": "dirt", "top": "dirt", "side": "dirt"}])
        assert row["glow"] == 1.5, (field, row)
        assert err == "", (field, err)


def test_index_a_later_block_with_a_bad_number_is_refused():
    try:
        _index_with_blocks([{"name": "a", "top": "fix_stone"}, {"name": "b", "side": "fix_stone", "glow": "x"}])
    except ValueError as e:
        assert "glow" in str(e) and "finite number" in str(e), str(e)
    else:
        raise AssertionError("a bad number in a later naming block was accepted")


def _pack_fixture(d):
    """Two materials at 128 px: pack_stone (no glow) and pack_glow (glowing), and their index."""
    maps_dir = Path(d) / "maps"
    _write_material_maps(maps_dir, "pack_stone")
    _write_material_maps(maps_dir, "pack_glow", glow=True)
    blocks = {"blocks": [{"name": "a", "material": "pack_stone"}, {"name": "b", "material": "pack_glow"}]}
    index_path = Path(d) / "materials.json"
    build_materials.index(manifest(_own_entry("pack_stone"), _own_entry("pack_glow")), blocks, maps_dir, index_path)
    return maps_dir, index_path


def _pack_tools():
    """The paths of ctt, b3sum and ktx, or None after printing which one is missing (the pack tests
    need all three and are skipped without them)."""
    for env, name in build_materials.TOOLS:
        try:
            build_materials.find_tool(env, name)
        except ValueError:
            print(f"skip: {name} not found")
            return None
    return build_materials._tools()


def test_missing_tool_is_a_clear_error():
    try:
        build_materials.find_tool("VOX_TEST_NO_SUCH_TOOL", "no-such-tool-xyz")
    except ValueError as e:
        assert "no-such-tool-xyz not found" in str(e) and "VOX_TEST_NO_SUCH_TOOL" in str(e), str(e)
    else:
        raise AssertionError("a missing tool was found")


def test_pack_refuses_more_than_256_layers_before_encoding():
    # Needs no tools: the layer check comes before ctt is looked up or run.
    with tempfile.TemporaryDirectory() as d:
        index_path = Path(d) / "materials.json"
        rows = [{"name": f"m{i}", "layer": i} for i in range(257)]
        index_path.write_text(json.dumps({"version": 1, "materials": rows}), encoding="utf-8")
        calls = []
        real = build_materials.encode_array
        build_materials.encode_array = lambda *a, **k: calls.append(a)
        try:
            build_materials.pack(index_path, Path(d) / "maps", Path(d) / "out", sizes=(128,), formats=("raw",))
        except ValueError as e:
            assert "257" in str(e) and "256" in str(e), str(e)
        else:
            raise AssertionError("257 layers were accepted")
        finally:
            build_materials.encode_array = real
        assert not calls, "ctt was called for a 257-layer pack"


def test_pack_names_are_blake3_of_the_bytes_and_manifest_lists_them():
    tools = _pack_tools()
    if tools is None:
        return
    with tempfile.TemporaryDirectory() as d:
        maps_dir, index_path = _pack_fixture(d)
        out = Path(d) / "packs"
        man = build_materials.pack(index_path, maps_dir, out, sizes=(128,), formats=("raw", "bc"))
        assert man["version"] == 1 and man["materials"] == 2, man
        # Three arrays (colour, normal, data) in each of raw and bc: six packs.
        assert len(man["packs"]) == 6, man["packs"]
        keys = [(p["size"], p["format"], p["map"]) for p in man["packs"]]
        assert keys == sorted(keys), keys
        listed = json.loads((out / "packs.json").read_text(encoding="utf-8"))
        assert listed == man, "packs.json is not the manifest pack() returned"
        assert (out / "packs.json").read_text(encoding="utf-8").endswith("}\n")
        files = sorted(p.name for p in out.iterdir())
        assert files == sorted([f"{p['blake3']}.ktx2" for p in man["packs"]] + ["packs.json"]), files
        for p in man["packs"]:
            path = out / f"{p['blake3']}.ktx2"
            assert path.stat().st_size == p["bytes"], p
            assert build_materials.blake3_hex(tools, path) == p["blake3"], p
            assert p["layers"] == 2, p
            assert p["map"] in ("colour", "normal", "data"), p


def test_pack_hashes_are_stable_across_runs():
    # ctt was byte-identical across runs when this was written; if that ever changes, this test
    # fails and the pack names change with it.
    tools = _pack_tools()
    if tools is None:
        return
    with tempfile.TemporaryDirectory() as d:
        maps_dir, index_path = _pack_fixture(d)
        a = build_materials.pack(index_path, maps_dir, Path(d) / "a", sizes=(128,), formats=("raw", "bc"))
        b = build_materials.pack(index_path, maps_dir, Path(d) / "b", sizes=(128,), formats=("raw", "bc"))
        assert a == b, "two runs gave different packs"
        assert sorted(p.name for p in (Path(d) / "a").iterdir()) == sorted(p.name for p in (Path(d) / "b").iterdir())


def test_pack_refuses_a_file_over_25_mib_unless_allowed():
    tools = _pack_tools()
    if tools is None:
        return
    real = build_materials.encode_array

    def big(tools, encoding, inputs, out_path, label):
        # A sparse file of one byte over the limit: the size check reads the size, not the bytes.
        with open(out_path, "wb") as f:
            f.truncate(build_materials.PACK_MAX_BYTES + 1)

    build_materials.encode_array = big
    try:
        with tempfile.TemporaryDirectory() as d:
            maps_dir, index_path = _pack_fixture(d)
            try:
                build_materials.pack(index_path, maps_dir, Path(d) / "out", sizes=(128,), formats=("raw",))
            except ValueError as e:
                assert "128 px raw colour" in str(e) and "25 MiB" in str(e), str(e)
            else:
                raise AssertionError("a pack over 25 MiB was accepted")
            err = io.StringIO()
            with contextlib.redirect_stderr(err):
                man = build_materials.pack(index_path, maps_dir, Path(d) / "big", sizes=(128,), formats=("raw",),
                                           allow_big=True)
            assert "warning" in err.getvalue() and "128 px raw colour" in err.getvalue(), err.getvalue()
            assert man["packs"][0]["bytes"] == build_materials.PACK_MAX_BYTES + 1, man["packs"][0]
    finally:
        build_materials.encode_array = real


def _write_blocks(d, blocks):
    path = Path(d) / "blocks.json"
    path.write_text(json.dumps({"blocks": blocks}), encoding="utf-8")
    return path


def _write_manifest(d, *entries):
    path = Path(d) / "sources.json"
    path.write_text(json.dumps(manifest(*entries)), encoding="utf-8")
    return path


def _two_materials(d):
    """Two own materials, the second glowing, with the index and fallback maps the build makes.
    Returns (manifest, index path, fallback dir)."""
    maps_dir = Path(d) / "maps"
    _write_material_maps(maps_dir, "fix_a")
    _write_material_maps(maps_dir, "fix_b", glow=True)
    man = manifest(_own_entry("fix_a"), _own_entry("fix_b"))
    index_path = Path(d) / "materials.json"
    build_materials.index(man, {"blocks": [{"name": "b", "material": "fix_b", "glow": 1.0}]}, maps_dir, index_path)
    fallback_dir = Path(d) / "fallback"
    for name in ("fix_a", "fix_b"):
        build_materials.fallback(name, maps_dir, fallback_dir)
    return man, index_path, fallback_dir


def test_check_empty_repo_manifest_passes():
    with tempfile.TemporaryDirectory() as d:
        notes = []
        problems = build_materials.check(
            materials.MANIFEST, Path(d) / "originals", Path(d) / "none.json", Path(d) / "fallback",
            _write_blocks(d, [{"name": "a", "top": "a"}]), notes)
        assert problems == [], problems
        assert any("no index at" in n for n in notes), notes


def test_check_non_cc0_manifest_fails():
    with tempfile.TemporaryDirectory() as d:
        man = _write_manifest(d, entry(licence="CC-BY-4.0"))
        problems = build_materials.check(man, Path(d) / "o", Path(d) / "i.json", Path(d) / "f", _write_blocks(d, []))
        assert any("licence" in p and "CC-BY-4.0" in p for p in problems), problems


def test_check_present_original_with_wrong_md5_fails():
    with tempfile.TemporaryDirectory() as d:
        originals = Path(d) / "originals"
        (originals / "granite").mkdir(parents=True)
        (originals / "granite" / "Example.zip").write_bytes(b"not the file")
        blocks = _write_blocks(d, [])
        man = _write_manifest(d, entry())  # GOOD_FILE's md5 is not the md5 of these bytes
        problems = build_materials.check(man, originals, Path(d) / "i.json", Path(d) / "f", blocks)
        assert any("granite" in p and "md5" in p for p in problems), problems
        right = dict(GOOD_FILE, md5=hashlib.md5(b"not the file").hexdigest())
        man = _write_manifest(d, entry(files=[right]))
        problems = build_materials.check(man, originals, Path(d) / "i.json", Path(d) / "f", blocks)
        assert problems == [], problems


def test_check_missing_original_is_a_note_and_a_foreign_link_fails():
    with tempfile.TemporaryDirectory() as d:
        blocks = _write_blocks(d, [])
        notes = []
        man = _write_manifest(d, entry())
        problems = build_materials.check(man, Path(d) / "o", Path(d) / "i.json", Path(d) / "f", blocks, notes)
        assert problems == [], problems
        assert any("Example.zip not downloaded" in n for n in notes), notes
        man = _write_manifest(d, entry(files=[dict(GOOD_FILE, url="https://evil.example/Example.zip")]))
        problems = build_materials.check(man, Path(d) / "o", Path(d) / "i.json", Path(d) / "f", blocks)
        assert any("evil.example" in p for p in problems), problems


def test_check_complete_materials_pass():
    with tempfile.TemporaryDirectory() as d:
        man, index_path, fallback_dir = _two_materials(d)
        man_path = _write_manifest(d, *man["materials"])
        blocks = _write_blocks(d, [{"name": "b", "material": "fix_b"}])
        problems = build_materials.check(man_path, Path(d) / "o", index_path, fallback_dir, blocks)
        assert problems == [], problems


def test_check_deleted_normal_map_fails_naming_it():
    with tempfile.TemporaryDirectory() as d:
        man, index_path, fallback_dir = _two_materials(d)
        man_path = _write_manifest(d, *man["materials"])
        blocks = _write_blocks(d, [])
        (fallback_dir / "fix_b.normal.png").unlink()
        problems = build_materials.check(man_path, Path(d) / "o", index_path, fallback_dir, blocks)
        assert problems == ["missing normal map for fix_b"], problems


def test_check_wrong_size_fallback_fails():
    with tempfile.TemporaryDirectory() as d:
        man, index_path, fallback_dir = _two_materials(d)
        man_path = _write_manifest(d, *man["materials"])
        (fallback_dir / "fix_a.rough.png").write_bytes(_png_bytes(np.full((64, 64), 200, dtype=np.uint8)))
        problems = build_materials.check(man_path, Path(d) / "o", index_path, fallback_dir, _write_blocks(d, []))
        assert problems == ["fix_a: rough map is 64 by 64, not 128 by 128"], problems


def test_check_glowing_material_needs_its_glow_map():
    with tempfile.TemporaryDirectory() as d:
        man, index_path, fallback_dir = _two_materials(d)
        man_path = _write_manifest(d, *man["materials"])
        (fallback_dir / "fix_b.glow.png").unlink()
        problems = build_materials.check(man_path, Path(d) / "o", index_path, fallback_dir, _write_blocks(d, []))
        assert problems == ["missing glow map for fix_b"], problems


def test_check_block_naming_unknown_material_fails():
    with tempfile.TemporaryDirectory() as d:
        man, index_path, fallback_dir = _two_materials(d)
        man_path = _write_manifest(d, *man["materials"])
        blocks = _write_blocks(d, [{"name": "x", "material": "nope"}])
        problems = build_materials.check(man_path, Path(d) / "o", index_path, fallback_dir, blocks)
        assert problems == ["block 'x' names unknown material 'nope'"], problems


def test_check_block_names_need_no_index():
    # With no index, the block check still runs against the manifest's names.
    with tempfile.TemporaryDirectory() as d:
        man = _write_manifest(d, _own_entry("fix_a"))
        none = Path(d) / "none.json"
        blocks = _write_blocks(d, [{"name": "x", "material": "nope"}])
        problems = build_materials.check(man, Path(d) / "o", none, Path(d) / "f", blocks)
        assert problems == ["block 'x' names unknown material 'nope'"], problems
        blocks = _write_blocks(d, [{"name": "y", "material": "fix_a"}, {"name": "z"}])
        problems = build_materials.check(man, Path(d) / "o", none, Path(d) / "f", blocks)
        assert problems == [], problems


def test_check_block_names_also_take_the_index_rows():
    # An index that exists adds its rows' names, since the engine reads the index.
    with tempfile.TemporaryDirectory() as d:
        _, index_path, fallback_dir = _two_materials(d)
        man = _write_manifest(d, _own_entry("fix_a"))
        blocks = _write_blocks(d, [{"name": "y", "material": "fix_b"}])
        problems = build_materials.check(man, Path(d) / "o", index_path, fallback_dir, blocks)
        assert problems == [], problems
        blocks = _write_blocks(d, [{"name": "y", "material": "fix_c"}])
        problems = build_materials.check(man, Path(d) / "o", index_path, fallback_dir, blocks)
        assert problems == ["block 'y' names unknown material 'fix_c'"], problems


def test_check_block_faces_must_name_materials():
    # Once a block has a `material`, each face it gives must be a material too; a block with no
    # `material` (glass, water, fire for now) may keep a legacy tile name.
    with tempfile.TemporaryDirectory() as d:
        man = _write_manifest(d, _own_entry("fix_a"), _own_entry("fix_b"))
        none = Path(d) / "none.json"
        good = {"name": "x", "material": "fix_a", "top": "fix_a", "side": "fix_b", "bottom": "fix_b",
                "side_covered": "fix_a"}
        problems = build_materials.check(man, Path(d) / "o", none, Path(d) / "f", _write_blocks(d, [good]))
        assert problems == [], problems
        for face in ("top", "side", "bottom", "side_covered"):
            bad = dict(good, **{face: "grass_side"})
            problems = build_materials.check(man, Path(d) / "o", none, Path(d) / "f", _write_blocks(d, [bad]))
            assert problems == [f"block 'x' {face} names unknown material 'grass_side'"], problems
        legacy = {"name": "glass", "top": "glass"}
        problems = build_materials.check(man, Path(d) / "o", none, Path(d) / "f", _write_blocks(d, [legacy]))
        assert problems == [], problems


def test_check_refuses_a_non_https_link_for_a_source_without_a_fetcher():
    with tempfile.TemporaryDirectory() as d:
        checked = {"url": "https://cgbookcase.com/terms", "date": "2026-12-01"}
        http = _write_manifest(d, entry(source="cgbookcase", licence_checked=checked,
                                        files=[dict(GOOD_FILE, url="http://cgbookcase.com/Example.zip")]))
        problems = build_materials.check(http, Path(d) / "o", Path(d) / "i.json", Path(d) / "f", _write_blocks(d, []))
        assert any("not an https link" in p for p in problems), problems
        good = _write_manifest(d, entry(source="cgbookcase", licence_checked=checked,
                                        files=[dict(GOOD_FILE, url="https://cgbookcase.com/Example.zip")]))
        notes = []
        problems = build_materials.check(good, Path(d) / "o", Path(d) / "i.json", Path(d) / "f",
                                         _write_blocks(d, []), notes)
        assert problems == [], problems
        assert any("no fetcher for source cgbookcase" in n for n in notes), notes


def test_check_reports_an_unreadable_original_and_a_duplicate_file_name():
    with tempfile.TemporaryDirectory() as d:
        originals = Path(d) / "originals"
        (originals / "granite").mkdir(parents=True)
        (originals / "granite" / "Example.zip").write_bytes(b"x")
        blocks = _write_blocks(d, [])
        man = _write_manifest(d, entry())
        real = fetch_materials.check_md5

        def unreadable(path, expected):
            raise PermissionError(13, "Permission denied")

        fetch_materials.check_md5 = unreadable
        try:
            problems = build_materials.check(man, originals, Path(d) / "i.json", Path(d) / "f", blocks)
        finally:
            fetch_materials.check_md5 = real
        assert any("cannot read" in p and "Permission denied" in p for p in problems), problems
        f1 = dict(GOOD_FILE, url="https://ambientcg.com/get?file=Example.zip")
        f2 = dict(GOOD_FILE, url="https://ambientcg.com/download/Example.zip")
        man = _write_manifest(d, entry(files=[f1, f2]))
        problems = build_materials.check(man, Path(d) / "o", Path(d) / "i.json", Path(d) / "f", blocks)
        assert problems == ["granite: two files are named Example.zip"], problems


def test_check_cli_exit_codes():
    with tempfile.TemporaryDirectory() as d:
        man, index_path, fallback_dir = _two_materials(d)
        man_path = _write_manifest(d, *man["materials"])
        args = ["check", "--manifest", str(man_path), "--originals", str(Path(d) / "o"),
                "--index", str(index_path), "--fallback", str(fallback_dir),
                "--blocks", str(_write_blocks(d, []))]
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            assert build_materials.main(args) == 0
        assert out.getvalue().strip().splitlines()[-1] == "OK", out.getvalue()
        (fallback_dir / "fix_a.colour.png").unlink()
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            assert build_materials.main(args) == 1
        assert "missing colour map for fix_a" in err.getvalue(), err.getvalue()


def test_credits_are_stable_and_name_the_asset():
    with tempfile.TemporaryDirectory() as d:
        first = _write_manifest(d, entry(), _own_entry("fix_own"))
        out = Path(d) / "CREDITS.md"
        text = build_materials.credits(first, out)
        assert build_materials.credits(first, out) == text
        assert out.read_text(encoding="utf-8") == text
        assert "CC0 1.0" in text
        assert "| granite | ambientcg | Granite001 | CC0-1.0 | [https://ambientcg.com/view?id=Granite001](https://ambientcg.com/view?id=Granite001) |" in text
        assert "| fix_own | own | made by tools/assets/build_materials.py from noise | CC0-1.0 |" in text
        # Rows are sorted by name, so the manifest's order does not change the file.
        reordered = _write_manifest(d, _own_entry("fix_own"), entry())
        assert build_materials.credits(reordered, out) == text


def test_cell_escapes_markdown_and_keeps_one_line():
    cell = build_materials._cell
    assert cell("a|b") == "a\\|b", cell("a|b")
    # The backslash is escaped first: \ becomes \\, then | becomes \|.
    assert cell("a\\|b") == "a\\\\\\|b", cell("a\\|b")
    assert cell("x\r\ny\tz\nw") == "x y z w", cell("x\r\ny\tz\nw")
    assert cell("<b>") == "\\<b\\>", cell("<b>")
    assert cell("`code`") == "\\`code\\`", cell("`code`")
    assert cell("[x](y)") == "\\[x\\](y)", cell("[x](y)")
    assert cell("  plain  ") == "plain", cell("  plain  ")


def test_link_cell_links_only_https_and_encodes_the_destination():
    link = build_materials._link_cell
    assert link("https://ambientcg.com/view?id=Granite001") == (
        "[https://ambientcg.com/view?id=Granite001](https://ambientcg.com/view?id=Granite001)")
    assert link("http://example.com/x") == "http://example.com/x", link("http://example.com/x")
    assert link("javascript:alert(1)") == "javascript:alert(1)", link("javascript:alert(1)")
    assert link("https://a.example/(x) y") == "[https://a.example/(x) y](https://a.example/%28x%29%20y)", link("https://a.example/(x) y")
    assert link("https://a.example/x|y") == "[https://a.example/x\\|y](https://a.example/x%7Cy)", link("https://a.example/x|y")


def test_credits_escape_a_hostile_asset_id():
    with tempfile.TemporaryDirectory() as d:
        hostile = "Gr|a\\n\rite"  # a pipe, a backslash and a CR in the id
        man = _write_manifest(d, entry(asset_id=hostile))
        text = build_materials.credits(man, Path(d) / "CREDITS.md")
        row = ("| granite | ambientcg | Gr\\|a\\\\n ite | CC0-1.0 | "
               "[https://ambientcg.com/view?id=Granite001](https://ambientcg.com/view?id=Granite001) |")
        assert row in text.split("\n"), text
        assert "\r" not in text, repr(text)


FIXTURE_NAMES = ("fix_stone", "fix_wood", "fix_glow")


def _tree_bytes(folder):
    """Every file under folder, keyed by its relative path, with its bytes."""
    root = Path(folder)
    return {str(p.relative_to(root)): p.read_bytes() for p in root.rglob("*") if p.is_file()}


def test_fixture_is_byte_identical_across_two_runs():
    if _pack_tools() is None:
        return
    with tempfile.TemporaryDirectory() as d:
        a = build_materials.fixture(Path(d) / "a")
        b = build_materials.fixture(Path(d) / "b")
        assert a == b, (a, b)
        files_a = _tree_bytes(Path(d) / "a")
        files_b = _tree_bytes(Path(d) / "b")
        assert files_a.keys() == files_b.keys(), (sorted(files_a), sorted(files_b))
        for name in files_a:
            assert files_a[name] == files_b[name], f"{name} differs between two runs"


def test_data_image_channels_from_maps():
    # Needs no tools: data_image only reads the maps. pack_glow's glow map is white, so its mask is 255
    # (the luminance of white); pack_stone has no glow map, so its mask is 0. R, G and A are height,
    # roughness and 255 in both.
    with tempfile.TemporaryDirectory() as d:
        maps_dir, _ = _pack_fixture(d)
        got = {}
        for name in ("pack_stone", "pack_glow"):
            path = build_materials.data_image(name, 128, maps_dir, Path(d) / f"{name}.data.png")
            with Image.open(path) as im:
                assert im.mode == "RGBA", im.mode
                got[name] = np.asarray(im, dtype=np.uint8)
        height = np.asarray(Image.open(maps_dir / "pack_glow" / "128" / "height.png"), dtype=np.uint8)
        for name in got:
            assert (got[name][..., 0] == height).all(), name
            assert (got[name][..., 1] == 200).all(), name
            assert (got[name][..., 3] == 255).all(), name
        assert (got["pack_stone"][..., 2] == 0).all()
        assert (got["pack_glow"][..., 2] == 255).all()


def test_fixture_data_channels_of_glow_and_stone():
    # fix_glow's glow map is lit (FIXTURE_GLOW_RGB) on its top; its luminance, rounded, is the mask. fix_stone
    # has no glow map, so its mask is all zero. Needs no tools.
    lit = round(sum(c * w for c, w in zip(build_materials.FIXTURE_GLOW_RGB, (0.299, 0.587, 0.114))))
    with tempfile.TemporaryDirectory() as d:
        maps_dir = Path(d) / "maps"
        build_materials._fixture_maps(maps_dir)
        data = {}
        for name in ("fix_glow", "fix_stone"):
            path = build_materials.data_image(name, 128, maps_dir, Path(d) / f"{name}.data.png")
            with Image.open(path) as im:
                data[name] = np.asarray(im.convert("RGBA"), dtype=np.uint8)
        glow_mask = data["fix_glow"][..., 2]
        assert glow_mask.any(), "fix_glow's mask is all zero"
        assert set(np.unique(glow_mask).tolist()) == {0, lit}, np.unique(glow_mask)
        assert not data["fix_stone"][..., 2].any(), "fix_stone's mask is not all zero"
        for name in data:
            assert (data[name][..., 3] == 255).all(), name
            height = np.asarray(Image.open(maps_dir / name / "128" / "height.png"), dtype=np.uint8)
            assert (data[name][..., 0] == height).all(), name


def test_fixture_index_has_four_rows_and_packs_list_three_layers():
    if _pack_tools() is None:
        return
    with tempfile.TemporaryDirectory() as d:
        out = Path(d) / "fixture"
        build_materials.fixture(out)
        table = json.loads((out / "materials.json").read_text(encoding="utf-8"))
        rows = table["materials"]
        # The variant fix_stone_red is the last row; it shares fix_stone's layer 0.
        assert [r["name"] for r in rows] == list(FIXTURE_NAMES) + ["fix_stone_red"], rows
        assert [r["layer"] for r in rows] == [0, 1, 2, 0], rows
        assert [r["slot"] for r in rows] == [0, 1, 2, 3], rows
        assert rows[3]["of"] == "fix_stone" and rows[3]["tint"] == [1.0, 0.4, 0.4], rows[3]
        assert {r["name"]: r["glow"] for r in rows}["fix_glow"] == 2.0
        assert all("glow_layer" not in r for r in rows), rows
        # Each row's non-default values come from its own block (build_materials.FIXTURE_BLOCKS).
        by_name = {r["name"]: r for r in rows}
        assert (by_name["fix_stone"]["bump"], by_name["fix_stone"]["relief"], by_name["fix_stone"]["soak"]) == (2.0, 0.7, 0.3), rows
        assert (by_name["fix_wood"]["tint"], by_name["fix_wood"]["relief"], by_name["fix_wood"]["metallic"]) == ([0.8, 0.6, 0.4], 0.5, 0.1), rows
        assert by_name["fix_stone"]["tint"] == [1.0, 1.0, 1.0] and by_name["fix_wood"]["bump"] == 1.0, rows
        packs = json.loads((out / "packs" / "packs.json").read_text(encoding="utf-8"))
        assert packs["materials"] == 3, packs
        assert sorted(p["map"] for p in packs["packs"]) == ["colour", "data", "normal"], packs
        assert all(p["size"] == 128 and p["format"] == "raw" and p["layers"] == 3 for p in packs["packs"]), packs
        for p in packs["packs"]:
            assert (out / "packs" / f"{p['blake3']}.ktx2").is_file(), p
        for name in FIXTURE_NAMES:
            for kind in ("colour", "normal", "height", "rough"):
                assert (out / f"{name}.{kind}.png").is_file(), (name, kind)
        assert (out / "fix_glow.glow.png").is_file()
        assert not (out / "fix_stone.glow.png").exists()


def test_committed_fixture_matches_a_fresh_build():
    # The engine's tests read the committed tree, so it must be what the generator makes now. Files are
    # compared byte for byte, except the KTX2 arrays: their names are their BLAKE3 hashes, so packs.json
    # must list the same hashes as a fresh build, each committed file must be named by its own hash, and
    # no file may be left over.
    tools = _pack_tools()
    if tools is None:
        return
    committed = Path(build_materials.FIXTURE_OUT)
    with tempfile.TemporaryDirectory() as d:
        fresh = Path(d) / "fresh"
        build_materials.fixture(fresh)
        plain_committed = {k: v for k, v in _tree_bytes(committed).items() if Path(k).parts[0] != "packs"}
        plain_fresh = {k: v for k, v in _tree_bytes(fresh).items() if Path(k).parts[0] != "packs"}
        assert plain_committed.keys() == plain_fresh.keys(), (sorted(plain_committed), sorted(plain_fresh))
        for name in plain_fresh:
            assert plain_committed[name] == plain_fresh[name], f"{name} differs from a fresh build; run build_materials.py fixture"
        packs_committed = json.loads((committed / "packs" / "packs.json").read_text(encoding="utf-8"))
        packs_fresh = json.loads((fresh / "packs" / "packs.json").read_text(encoding="utf-8"))
        assert packs_committed == packs_fresh, "packs.json differs from a fresh build; run build_materials.py fixture"
        hashes = {p["blake3"] for p in packs_fresh["packs"]}
        on_disk = {p.name for p in (committed / "packs").glob("*.ktx2")}
        assert on_disk == {h + ".ktx2" for h in hashes}, (sorted(on_disk), sorted(hashes))
        for h in hashes:
            got = build_materials.blake3_hex(tools, committed / "packs" / (h + ".ktx2"))
            assert got == h, f"{h}.ktx2 hashes to {got}"


# ---------------------------------------------------------------- variants (P5.6)


def _variant_entry(name, of, **changes):
    """A valid manifest entry for a variant of `of`: no files, its base's name as asset_id."""
    e = entry(name=name, source="variant", of=of, asset_id=of, files=[])
    e.update(changes)
    return e


def _variant_setup(d):
    """Manifest [fix_a, fix_a_red (variant of fix_a), fix_b], their maps, and the blocks: fix_b's
    block gives it glow, and fix_a_red's block gives it a bump but no tint. Returns the table."""
    maps_dir = Path(d) / "maps"
    _write_material_maps(maps_dir, "fix_a")
    _write_material_maps(maps_dir, "fix_b", glow=True)
    man = manifest(
        _own_entry("fix_a"),
        _variant_entry("fix_a_red", "fix_a", tint=[1.0, 0.4, 0.4]),
        _own_entry("fix_b"),
    )
    blocks = {"blocks": [
        {"name": "r", "material": "fix_a_red", "bump": 0.5, "relief": 0.3},
        {"name": "b", "material": "fix_b", "glow": 1.0},
    ]}
    return build_materials.index(man, blocks, maps_dir, Path(d) / "materials.json")


def test_variant_gets_its_own_row_with_the_base_layer_and_its_tint():
    with tempfile.TemporaryDirectory() as d:
        table = _variant_setup(d)
        rows = table["materials"]
        assert [r["name"] for r in rows] == ["fix_a", "fix_a_red", "fix_b"], rows
        assert [r["slot"] for r in rows] == [0, 1, 2], rows
        # The variant shares fix_a's layer; fix_b, the next non-variant, takes layer 1.
        assert [r["layer"] for r in rows] == [0, 0, 1], rows
        assert rows[1]["of"] == "fix_a" and "of" not in rows[0] and "of" not in rows[2], rows
        assert rows[1]["tint"] == [1.0, 0.4, 0.4], rows[1]
        assert rows[0]["tint"] == [1.0, 1.0, 1.0], rows[0]
        # Its other values come from the block that names it; its colour (average) is its base's
        # times its tint, as the shader draws it (so the far field shows it tinted too).
        assert (rows[1]["bump"], rows[1]["relief"]) == (0.5, 0.3), rows[1]
        expect = [round(a * t, 6) for a, t in zip(rows[0]["average"], [1.0, 0.4, 0.4])]
        assert all(abs(x - y) < 1e-5 for x, y in zip(rows[1]["average"], expect)), rows
        assert rows[2]["glow"] == 1.0, rows[2]


def test_variant_without_a_tint_takes_the_blocks_tint_or_white():
    with tempfile.TemporaryDirectory() as d:
        maps_dir = Path(d) / "maps"
        _write_material_maps(maps_dir, "fix_a")
        man = manifest(_own_entry("fix_a"), _variant_entry("fix_a_blue", "fix_a"), _variant_entry("fix_a_pale", "fix_a"))
        blocks = {"blocks": [{"name": "b", "material": "fix_a_blue", "tint": [0.2, 0.3, 0.9]}]}
        rows = build_materials.index(man, blocks, maps_dir, Path(d) / "m.json")["materials"]
        assert rows[1]["tint"] == [0.2, 0.3, 0.9], rows[1]
        assert rows[2]["tint"] == [1.0, 1.0, 1.0], rows[2]
        assert [r["layer"] for r in rows] == [0, 0, 0], rows


def test_variant_of_an_unknown_or_later_material_is_refused():
    base = [_own_entry("fix_a"), _own_entry("fix_b")]
    refused = [
        manifest(_variant_entry("v", "nope")),
        manifest(_variant_entry("v", "fix_b"), _own_entry("fix_b")),
        manifest(_variant_entry("v", "v")),
        manifest(*base, _variant_entry("v", "fix_a"), _variant_entry("w", "v")),
        manifest(*base, _variant_entry("v", "fix_a", asset_id="fix_b")),
    ]
    for man in refused:
        assert materials.validate(man), man
    assert materials.validate(manifest(*base, _variant_entry("v", "fix_a"))) == []


def test_variant_fields_are_checked():
    base = [_own_entry("fix_a")]
    bad = {
        "tint": [1.0, 0.4],
        "files": [GOOD_FILE],
        "glow_mask": "full",
    }
    for field, value in bad.items():
        errors = materials.validate(manifest(*base, _variant_entry("v", "fix_a", **{field: value})))
        assert errors, field
    for tint in ([1.0, 2.5, 1.0], [-0.1, 1.0, 1.0], [float("nan"), 1.0, 1.0], [True, 1.0, 1.0], "red"):
        assert materials.validate(manifest(*base, _variant_entry("v", "fix_a", tint=tint))), tint
    assert materials.validate(manifest(*base, _variant_entry("v", "fix_a", tint=[0.0, 1.0, 2.0]))) == []
    # 'of' and 'tint' belong to variants only.
    assert materials.validate(manifest(*base, _own_entry("fix_b") | {"of": "fix_a"})), "of on a non-variant"
    assert materials.validate(manifest(*base, _own_entry("fix_b") | {"tint": [1, 1, 1]})), "tint on a non-variant"


def test_packs_and_fallback_hold_base_layers_only():
    with tempfile.TemporaryDirectory() as d:
        _variant_setup(d)
        bases = build_materials._pack_rows(Path(d) / "materials.json")
        assert [r["name"] for r in bases] == ["fix_a", "fix_b"], bases
        assert [r["layer"] for r in bases] == [0, 1], bases
    tools = _pack_tools()
    if tools is None:
        return
    with tempfile.TemporaryDirectory() as d:
        _variant_setup(d)
        maps_dir = Path(d) / "maps"
        man = build_materials.pack(Path(d) / "materials.json", maps_dir, Path(d) / "packs", sizes=(128,), formats=("raw",))
        assert man["materials"] == 2, man
        assert all(p["layers"] == 2 for p in man["packs"]), man["packs"]


def test_fallback_builds_for_bases_and_check_accepts_the_variant():
    with tempfile.TemporaryDirectory() as d:
        maps_dir = Path(d) / "maps"
        _write_material_maps(maps_dir, "fix_a")
        _write_material_maps(maps_dir, "fix_b", glow=True)
        man = manifest(_own_entry("fix_a"), _variant_entry("fix_a_red", "fix_a", tint=[1.0, 0.4, 0.4]), _own_entry("fix_b"))
        blocks_path = _write_blocks(d, [{"name": "b", "material": "fix_b", "glow": 1.0}])
        index_path = Path(d) / "materials.json"
        build_materials.index(man, blocks_path, maps_dir, index_path)
        fallback_dir = Path(d) / "fallback"
        for name in ("fix_a", "fix_b"):
            build_materials.fallback(name, maps_dir, fallback_dir)
        # The variant has no PNGs, and the check does not ask for any.
        notes = []
        problems = build_materials.check(_write_manifest(d, *man["materials"]), Path(d) / "originals",
                                         index_path, fallback_dir, blocks_path, notes)
        assert problems == [], problems


TESTS = [v for k, v in sorted(globals().items()) if k.startswith("test_") and callable(v)]


def main():
    failed = 0
    for t in TESTS:
        try:
            t()
        except Exception:
            failed += 1
            print(f"FAIL {t.__name__}", file=sys.stderr)
            traceback.print_exc()
    if failed:
        print(f"{failed} of {len(TESTS)} failed", file=sys.stderr)
        return 1
    print("OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
