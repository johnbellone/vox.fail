#!/usr/bin/env python3
"""Download the original files of the CC0 materials in data/materials/sources.json.

ambientCG and Poly Haven are built here; other sources are reported as skipped.
Each file goes to <out>/<material>/<file name>, is streamed to a .part file, must be exactly the
manifest's `bytes` (above 0, at most 2 GiB), and must match its `md5`. Files already present with
the right md5 are kept. Links must be https on the source's own host, and redirects are followed
only to the hosts REDIRECT_HOSTS names. Zips are kept as they are; extracting them is
build_materials.py's job.

    python3 tools/assets/fetch_materials.py --dry-run          # print the plan; no network
    python3 tools/assets/fetch_materials.py [--only NAME] [--out DIR] [--manifest PATH]

Exit status: 0 when every planned file is present, 1 on any failure, 2 for a bad --only name.
"""
import argparse
import hashlib
import http.client
import math
import os
import posixpath
import sys
import urllib.parse
import urllib.request
from pathlib import Path

import materials

DEFAULT_OUT = materials.ROOT / "build" / "materials" / "originals"
USER_AGENT = "vox.fail-materials/1 (+https://vox.fail)"
TIMEOUT_S = 60
CHUNK = 1 << 20
# The host each source's links must name, over https. plan() refuses any other link before
# anything is fetched, and download() checks again. Hostnames are compared whole, so
# "cdn.ambientcg.com" is not "ambientcg.com".
SOURCE_HOSTS = {
    "ambientcg": ("ambientcg.com",),
    "polyhaven": ("dl.polyhaven.org",),
}
# Hosts a download may be redirected to, per source. ambientCG's /get links answer with a redirect
# to its download host (checked 2026-12-01: acg-download.struffelproductions.com, ambientCG's
# operator); a "*." entry would match any subdomain of a name.
# Poly Haven serves its files from its own host, so it allows no redirect elsewhere. Every hop is
# checked. The manifest's md5 still decides whether the bytes are right: anyone can hold a bucket
# on a shared storage host, so this allowlist limits where the fetcher goes, not what it gets.
REDIRECT_HOSTS = {
    "ambientcg": ("ambientcg.com", "acg-download.struffelproductions.com"),
    "polyhaven": ("dl.polyhaven.org",),
}
POLYHAVEN_MAPS = ("Diffuse", "nor_gl", "nor_dx", "Displacement", "Rough", "arm", "AO")


class DownloadError(Exception):
    """A file could not be fetched or did not match the manifest."""


def check_md5(path, expected):
    """True when the file at `path` has the md5 hex digest `expected`."""
    digest = hashlib.md5(usedforsecurity=False)
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(CHUNK), b""):
            digest.update(chunk)
    return digest.hexdigest() == expected.lower()


def host_allowed(url, hosts):
    """True when `url` is https, names no user or port, and its hostname is one of `hosts`.
    An entry "*.example.com" matches any subdomain of example.com; any other entry must match the
    hostname exactly."""
    parts = urllib.parse.urlsplit(url)
    if parts.scheme != "https" or "@" in parts.netloc or ":" in parts.netloc:
        return False
    host = parts.hostname or ""
    for h in hosts:
        if h.startswith("*."):
            if host.endswith(h[1:]) and host != h[2:]:
                return True
        elif host == h:
            return True
    return False


def file_name(url):
    """The name to save a download under. ambientCG's links end in /get?file=<name>, so the
    name is taken from the query when there is one."""
    parts = urllib.parse.urlsplit(url)
    query = urllib.parse.parse_qs(parts.query)
    name = posixpath.basename(query.get("file", [""])[0] or parts.path)
    if not name or name in (".", ".."):
        raise ValueError(f"no file name in {url!r}")
    return name


def _check_licence_field(obj, where):
    """Refuse an API object whose licence field, if it has one, does not say CC0."""
    for key in ("license", "licence"):
        if key in obj:
            value = obj[key]
            if not (isinstance(value, str) and "CC0" in value):
                raise ValueError(f"{where} says {key} {value!r}, not CC0; refusing")


def resolve_ambientcg(api_json, attribute):
    """Return (url, size) of the zip download for `attribute` (such as "4K-PNG") in an
    ambientCG full_json answer. Raises ValueError when the answer is not usable or not CC0.

    ambientCG licenses every asset under CC0 1.0 (docs.ambientcg.com/license). The answer has no
    licence field today; if one appears, it must say CC0.
    """
    if not isinstance(api_json, dict):
        raise ValueError("API answer is not an object")
    _check_licence_field(api_json, "API answer")
    found = api_json.get("foundAssets")
    if not isinstance(found, list) or len(found) != 1 or not isinstance(found[0], dict):
        raise ValueError("API answer must have exactly one foundAssets object")
    asset = found[0]
    _check_licence_field(asset, "asset")
    try:
        downloads = asset["downloadFolders"]["default"]["downloadFiletypeCategories"]["zip"]["downloads"]
    except (KeyError, TypeError):
        raise ValueError("API answer has no zip downloads") from None
    if not isinstance(downloads, list):
        raise ValueError("API answer's zip downloads are not a list")

    for d in downloads:
        if not isinstance(d, dict) or d.get("attribute") != attribute:
            continue
        url = d.get("downloadLink")
        size = d.get("size")
        if not (isinstance(url, str) and url):
            raise ValueError(f"download {attribute!r} has no downloadLink")
        if not isinstance(size, int) or isinstance(size, bool) or size < 0:
            raise ValueError(f"download {attribute!r} has no integer size")
        if not host_allowed(url, SOURCE_HOSTS["ambientcg"]):
            raise ValueError(f"download {attribute!r} is not an https ambientCG link: {url!r}")
        return url, size

    available = sorted(str(d.get("attribute")) for d in downloads if isinstance(d, dict))
    raise ValueError(f"no {attribute!r} download; the answer has: {', '.join(available) or 'none'}")


def _polyhaven_listing(files_json):
    """The map, resolution and format triples an /files/<id> answer offers, for error messages."""
    listed = []
    for key in POLYHAVEN_MAPS:
        node = files_json.get(key)
        if not isinstance(node, dict):
            continue
        for res, fmts in node.items():
            if isinstance(fmts, dict):
                listed.extend(f"{key} {res}/{fmt}" for fmt, d in fmts.items() if isinstance(d, dict))
    return sorted(listed)


def resolve_polyhaven(files_json, map_key, res, fmt):
    """Return (url, size, md5) of one Poly Haven download: the `fmt` file (such as "png") at
    resolution `res` (such as "1k") of map `map_key` (such as "nor_gl") in a /files/<id> answer.
    Raises ValueError when the answer lacks it, or the link is not https on dl.polyhaven.org.

    Poly Haven licenses every asset under CC0 (polyhaven.com/license). Its links are refused
    from any other host, so a manifest cannot send the fetcher elsewhere.
    """
    if map_key not in POLYHAVEN_MAPS:
        raise ValueError(f"unknown Poly Haven map {map_key!r}; use one of {', '.join(POLYHAVEN_MAPS)}")
    if not isinstance(files_json, dict):
        raise ValueError("API answer is not an object")
    _check_licence_field(files_json, "API answer")

    node = files_json.get(map_key)
    d = node.get(res) if isinstance(node, dict) else None
    d = d.get(fmt) if isinstance(d, dict) else None
    if not isinstance(d, dict):
        listed = _polyhaven_listing(files_json)
        raise ValueError(
            f"no {map_key} {res} {fmt} download; the answer has: {', '.join(listed) or 'none'}"
        )

    url = d.get("url")
    size = d.get("size")
    md5 = d.get("md5")
    if not (isinstance(url, str) and url):
        raise ValueError(f"{map_key} {res} {fmt} has no url")
    if not host_allowed(url, SOURCE_HOSTS["polyhaven"]):
        raise ValueError(
            f"{map_key} {res} {fmt} is not an https {SOURCE_HOSTS['polyhaven'][0]} link: {url!r}"
        )
    if not isinstance(size, int) or isinstance(size, bool) or size < 0:
        raise ValueError(f"{map_key} {res} {fmt} has no integer size")
    if not (isinstance(md5, str) and materials.MD5_RE.fullmatch(md5.lower())):
        raise ValueError(f"{map_key} {res} {fmt} has no md5 of 32 hex digits")
    return url, size, md5.lower()


def polyhaven_metres(info_json):
    """Physical width of a Poly Haven material in metres: dimensions[0] of its /info/<id>
    answer, which is in millimetres. None when the answer has no positive width."""
    if not isinstance(info_json, dict):
        return None
    dims = info_json.get("dimensions")
    if not isinstance(dims, list) or not dims:
        return None
    width = dims[0]
    if isinstance(width, bool) or not isinstance(width, (int, float)):
        return None
    if not math.isfinite(width) or width <= 0:
        return None
    return width / 1000.0


def plan(manifest, out, only=None):
    """Work out what a run would fetch. Returns (jobs, skips): jobs is a list of dicts with
    name, source, url, dest, md5 and bytes; skips is a list of lines to print for the other
    sources. Raises ValueError for a link off its source's host, or two files that would share a
    name, before anything is fetched."""
    jobs = []
    skips = []
    for m in manifest["materials"]:
        name = m["name"]
        if only and name != only:
            continue
        source = m["source"]
        if source == "own":
            skips.append(f"skip {name}: own, nothing to download")
            continue
        if source not in materials.FETCHED_SOURCES:
            skips.append(f"skip {name}: {source} fetcher not built")
            continue
        if m["licence"] != materials.LICENCE:
            raise ValueError(f"{name}: {source} material must be {materials.LICENCE}")
        seen = set()
        for f in m["files"]:
            url = f["url"]
            if not host_allowed(url, SOURCE_HOSTS[source]):
                raise ValueError(
                    f"{name}: {source} links must be https on {', '.join(SOURCE_HOSTS[source])}; "
                    f"refusing {url!r}"
                )
            fname = file_name(url)
            # Two files with one name would overwrite each other in the material's folder.
            if fname in seen:
                raise ValueError(f"{name}: two files would both be saved as {fname!r}")
            seen.add(fname)
            jobs.append({
                "name": name,
                "source": source,
                "url": url,
                "dest": Path(out) / name / fname,
                "md5": f["md5"],
                "bytes": f["bytes"],
            })
    return jobs, skips


class PinnedRedirects(urllib.request.HTTPRedirectHandler):
    """Follows a redirect only to an https host in `hosts`. urllib would otherwise follow it to
    any host or scheme the server names."""

    def __init__(self, hosts):
        self.hosts = tuple(hosts)

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        target = urllib.parse.urljoin(req.full_url, newurl)
        if not host_allowed(target, self.hosts):
            raise DownloadError(f"redirected to {target!r}, which is not an allowed https host")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def _opener(redirect_hosts):
    """An opener that follows only the redirects `redirect_hosts` allow."""
    return urllib.request.build_opener(PinnedRedirects(redirect_hosts))


def download(url, part, limit, source):
    """Stream `url` into the file `part`. `url` must be https on the source's host, and redirects
    may go only to REDIRECT_HOSTS[source]. `limit` is the manifest's size: it must be above 0 and
    at most materials.MAX_BYTES, so an unset or huge size cannot lift the cap. Refuses to write
    more than `limit` bytes. Returns the number of bytes written."""
    if not (isinstance(limit, int) and not isinstance(limit, bool) and 0 < limit <= materials.MAX_BYTES):
        raise DownloadError(f"size limit {limit!r} is not between 1 and {materials.MAX_BYTES} bytes")
    if not host_allowed(url, SOURCE_HOSTS[source]):
        raise DownloadError(f"{url!r} is not an https {source} link")
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    total = 0
    with _opener(REDIRECT_HOSTS[source]).open(req, timeout=TIMEOUT_S) as resp, open(part, "wb") as f:
        while True:
            chunk = resp.read(CHUNK)
            if not chunk:
                break
            total += len(chunk)
            if total > limit:
                raise DownloadError(f"more than the manifest's {limit} bytes")
            f.write(chunk)
    return total


def fetch_one(job):
    """Fetch one planned file unless it is already there with the right md5. Returns "have" or
    "got"; raises DownloadError or OSError on failure, leaving no .part file behind."""
    dest = job["dest"]
    if dest.exists() and check_md5(dest, job["md5"]):
        return "have"
    dest.parent.mkdir(parents=True, exist_ok=True)
    part = dest.with_name(dest.name + ".part")
    try:
        total = download(job["url"], part, job["bytes"], job["source"])
        if total != job["bytes"]:
            raise DownloadError(f"{total} bytes, the manifest says {job['bytes']}")
        if not check_md5(part, job["md5"]):
            raise DownloadError("md5 does not match the manifest")
        os.replace(part, dest)
    finally:
        if part.exists():
            part.unlink()
    return "got"


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--manifest", type=Path, default=materials.MANIFEST)
    ap.add_argument("--out", type=Path, default=DEFAULT_OUT)
    ap.add_argument("--dry-run", action="store_true", help="print the plan and fetch nothing")
    ap.add_argument("--only", metavar="NAME", help="fetch only this material")
    args = ap.parse_args(argv)

    try:
        manifest = materials.load(args.manifest)
    except (OSError, ValueError) as e:
        print(f"{args.manifest}: {e}", file=sys.stderr)
        return 1
    errors = materials.validate(manifest)
    if errors:
        for e in errors:
            print(e, file=sys.stderr)
        return 1
    if args.only and args.only not in {m["name"] for m in manifest["materials"]}:
        print(f"no material named {args.only!r} in {args.manifest}", file=sys.stderr)
        return 2

    try:
        jobs, skips = plan(manifest, args.out, args.only)
    except ValueError as e:
        print(e, file=sys.stderr)
        return 1
    for line in skips:
        print(line)
    if not jobs:
        print("nothing to fetch")
        return 0

    if args.dry_run:
        for j in jobs:
            print(f"{j['name']}: {j['url']} -> {j['dest']} ({j['bytes']} bytes)")
        return 0

    failed = 0
    for j in jobs:
        try:
            state = fetch_one(j)
        except (DownloadError, OSError, ValueError, http.client.HTTPException) as e:
            print(f"FAIL {j['name']}: {j['url']}: {e}", file=sys.stderr)
            failed += 1
            continue
        print(f"{state} {j['name']}: {j['dest']}")
    if failed:
        print(f"{failed} of {len(jobs)} files failed", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
