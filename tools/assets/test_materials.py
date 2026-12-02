#!/usr/bin/env python3
"""Tests for materials.py: the manifest validator, the writer and the repo's own manifest.

    python3 tools/assets/test_materials.py      # prints OK, or the failing test and exits 1
"""
import contextlib
import copy
import io
import json
import os
import sys
import tempfile
import traceback
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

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
