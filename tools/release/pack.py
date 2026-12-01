#!/usr/bin/env python3
"""Pack a staged release folder into a download that can be checked, inside and out.

    pack.py pack <folder> <archive> [--top NAME] [--exec PATH]...
        Write <folder>/MANIFEST.sha256 (the SHA-256 of every other file in it), then pack the
        folder into <archive> (.tar.gz or .zip) under one top folder, NAME (by default the
        archive's name without its extension). The same files give the same bytes every time:
        entries sorted, owners and dates fixed (SOURCE_DATE_EPOCH, else 2000-01-01), modes
        reduced to 0755 (folders and programs) or 0644, gzip with no name or time in its header.
        --exec marks a path (relative to the folder) as a program even where the file system
        doesn't keep the bit (a Windows runner).
    pack.py sums <SHA256SUMS> <file>...
        Write a sha256sum-style list of the files (by base name), sorted, for `sha256sum -c`.
    pack.py verify <folder>
        Check an unpacked folder against its MANIFEST.sha256: every listed file there and
        unchanged, and nothing else beside it. Exits 1 and says what differs otherwise.
    pack.py manifest <folder> <out.json> --version ID --platform P --entry PATH [--exec PATH]...
        Write the launcher's per-platform manifest for a staged folder (docs/design/launcher.md,
        "Formats (as built)"): every file except MANIFEST.sha256, with its SHA-256, size and
        whether it is a program (--exec, and always the entry). ID matches
        ^v[A-Za-z0-9._-]{1,63}$; P is windows-x64, linux-x64 or macos-universal. Refuses any
        path the launcher would refuse, and two paths equal ignoring case.

The manifest is inside the archive and the archive's own checksum is in SHA256SUMS, which the
release workflows sign (cosign) and attest (GitHub build provenance): see
docs/help/verify-downloads.md. Standard library only, so it runs the same on the Linux, Windows
and macOS runners.
"""

import gzip
import hashlib
import io
import json
import os
import re
import stat
import sys
import tarfile
import time
import unicodedata
import zipfile
from pathlib import Path, PurePosixPath

MANIFEST = "MANIFEST.sha256"
# zip can't go before 1980; a fixed date keeps archives byte-identical between builds
DEFAULT_EPOCH = 946684800  # 2000-01-01T00:00:00Z
# A version id is a folder name, and its marker is <id>.ok, so it ends in a letter or digit and
# not in a suffix that another id's marker, staging or backup name uses (vox-dist's valid_version_id).
VERSION_RE = re.compile(r"v[A-Za-z0-9._-]{0,62}[A-Za-z0-9]")
VERSION_BAD_ENDS = (".ok", ".tmp", ".old")
PLATFORMS = ("windows-x64", "linux-x64", "macos-universal")
# Windows reserves these names with or without an extension, so a file can't be unpacked as one
DEVICE_NAMES = {"CON", "PRN", "AUX", "NUL", *(f"COM{i}" for i in range(1, 10)), *(f"LPT{i}" for i in range(1, 10))}


def epoch() -> int:
    v = os.environ.get("SOURCE_DATE_EPOCH", "").strip()
    try:
        return max(int(v), 315532800) if v else DEFAULT_EPOCH  # 1980-01-01 at the earliest
    except ValueError:
        sys.exit(f"pack: SOURCE_DATE_EPOCH isn't a whole number: {v!r}")


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def walk(folder: Path) -> list[str]:
    """Every file under `folder`, as sorted POSIX paths relative to it. Links are refused: a
    download unpacks the same everywhere, and Windows can't be trusted to make them."""
    out = []
    for dirpath, dirnames, filenames in os.walk(folder):
        dirnames.sort()
        for name in dirnames + filenames:
            p = Path(dirpath) / name
            if p.is_symlink():
                sys.exit(f"pack: {p} is a symbolic link; stage real files only")
        for name in filenames:
            rel = (Path(dirpath) / name).relative_to(folder).as_posix()
            if any(c in rel for c in "\n\r\\"):
                sys.exit(f"pack: a path can't hold a new line or a backslash: {rel!r}")
            out.append(rel)
    return sorted(out)


def write_manifest(folder: Path) -> list[str]:
    files = [f for f in walk(folder) if f != MANIFEST]
    if not files:
        sys.exit(f"pack: {folder} has no files")
    lines = [f"{sha256(folder / f)}  {f}\n" for f in files]
    (folder / MANIFEST).write_text("".join(lines), encoding="utf-8", newline="\n")
    return files + [MANIFEST]


def is_exec(folder: Path, rel: str, forced: set[str]) -> bool:
    if rel in forced:
        return True
    return bool((folder / rel).stat().st_mode & stat.S_IXUSR)


def folders_of(files: list[str]) -> list[str]:
    seen = set()
    for f in files:
        parts = PurePosixPath(f).parts[:-1]
        for i in range(1, len(parts) + 1):
            seen.add("/".join(parts[:i]))
    return sorted(seen)


def pack_tar(folder: Path, files: list[str], out: Path, top: str, forced: set[str], when: int) -> None:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.PAX_FORMAT) as tar:
        entries = [(d, True) for d in [""] + folders_of(files)] + [(f, False) for f in files]
        entries.sort(key=lambda e: e[0])
        for rel, is_dir in entries:
            info = tarfile.TarInfo(f"{top}/{rel}".rstrip("/"))
            info.mtime = when
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            if is_dir:
                info.type = tarfile.DIRTYPE
                info.mode = 0o755
                tar.addfile(info)
            else:
                path = folder / rel
                info.size = path.stat().st_size
                info.mode = 0o755 if is_exec(folder, rel, forced) else 0o644
                with open(path, "rb") as f:
                    tar.addfile(info, f)
    # mtime=0 and no file name in the gzip header, so the same tar gives the same bytes
    with open(out, "wb") as raw, gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0, compresslevel=9) as gz:
        gz.write(buf.getvalue())


def pack_zip(folder: Path, files: list[str], out: Path, top: str, forced: set[str], when: int) -> None:
    date = time.gmtime(when)[:6]
    with zipfile.ZipFile(out, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for d in [""] + folders_of(files):
            info = zipfile.ZipInfo(f"{top}/{d}".rstrip("/") + "/", date_time=date)
            info.create_system = 3  # Unix, so the modes below are read
            info.external_attr = (stat.S_IFDIR | 0o755) << 16 | 0x10
            z.writestr(info, b"")
        for rel in files:
            info = zipfile.ZipInfo(f"{top}/{rel}", date_time=date)
            info.create_system = 3
            mode = 0o755 if is_exec(folder, rel, forced) else 0o644
            info.external_attr = (stat.S_IFREG | mode) << 16
            info.compress_type = zipfile.ZIP_DEFLATED
            with open(folder / rel, "rb") as f:
                z.writestr(info, f.read(), compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)


def cmd_pack(args: list[str]) -> None:
    if len(args) < 2:
        sys.exit(__doc__)
    folder, out = Path(args[0]), Path(args[1])
    top, forced, rest = None, set(), args[2:]
    while rest:
        flag = rest.pop(0)
        if flag == "--top" and rest:
            top = rest.pop(0)
        elif flag == "--exec" and rest:
            forced.add(PurePosixPath(rest.pop(0)).as_posix())
        else:
            sys.exit(f"pack: unknown argument {flag!r}")
    if not folder.is_dir():
        sys.exit(f"pack: {folder} isn't a folder")
    name = out.name
    kind = "tar" if name.endswith(".tar.gz") else "zip" if name.endswith(".zip") else None
    if kind is None:
        sys.exit("pack: the archive's name must end in .tar.gz or .zip")
    top = top or name.removesuffix(".tar.gz").removesuffix(".zip")
    if not top or "/" in top or "\\" in top or top in (".", ".."):
        sys.exit(f"pack: {top!r} can't be the top folder")
    for f in forced:
        if not (folder / f).is_file():
            sys.exit(f"pack: --exec {f}: no such file in {folder}")
    files = write_manifest(folder)
    out.parent.mkdir(parents=True, exist_ok=True)
    (pack_tar if kind == "tar" else pack_zip)(folder, files, out, top, forced, epoch())
    print(f"pack: {out} ({len(files)} files under {top}/, {out.stat().st_size:,} bytes)")


def cmd_sums(args: list[str]) -> None:
    if len(args) < 2:
        sys.exit(__doc__)
    out, files = Path(args[0]), [Path(a) for a in args[1:]]
    names = [f.name for f in files]
    if len(set(names)) != len(names):
        sys.exit("pack: two files share a name")
    lines = sorted(f"{sha256(f)}  {f.name}\n" for f in files)
    out.write_text("".join(lines), encoding="utf-8", newline="\n")
    print("".join(lines), end="")


def cmd_verify(args: list[str]) -> None:
    if len(args) != 1:
        sys.exit(__doc__)
    folder = Path(args[0])
    manifest = folder / MANIFEST
    if not manifest.is_file():
        sys.exit(f"verify: {folder} has no {MANIFEST}")
    listed = {}
    for n, line in enumerate(manifest.read_text(encoding="utf-8").splitlines(), 1):
        digest, sep, rel = line.partition("  ")
        if not sep or len(digest) != 64 or not rel:
            sys.exit(f"verify: {MANIFEST} line {n} isn't '<sha256>  <path>'")
        listed[rel] = digest
    problems = []
    present = set(f for f in walk(folder) if f != MANIFEST)
    for rel, digest in sorted(listed.items()):
        if rel not in present:
            problems.append(f"missing: {rel}")
        elif sha256(folder / rel) != digest:
            problems.append(f"changed: {rel}")
    for rel in sorted(present - set(listed)):
        problems.append(f"not in the manifest: {rel}")
    if problems:
        print("\n".join(problems))
        sys.exit(f"verify: {folder} doesn't match its manifest ({len(problems)} problems)")
    print(f"verify: {folder}: all {len(listed)} files match")


def path_ok(rel: str) -> bool:
    """The launcher's path rules (docs/design/launcher.md, "Formats (as built)"): relative POSIX,
    at most 1,024 bytes, components of 1 to 255 bytes that Windows can also create."""
    try:
        if not rel or len(rel.encode("utf-8")) > 1024:
            return False
    except UnicodeEncodeError:
        return False  # a name that isn't UTF-8 can't go in the manifest
    for part in rel.split("/"):
        if not 1 <= len(part.encode("utf-8")) <= 255 or part in (".", ".."):
            return False
        if any(c in part for c in "\\:") or any(unicodedata.category(c) == "Cc" for c in part):
            return False
        if part[-1] in ". ":
            return False
        # Windows drops trailing spaces from the name, so `CON .txt` is the console too (as path.rs)
        if part.split(".", 1)[0].rstrip(" ").upper() in DEVICE_NAMES:
            return False
    return True


def cmd_manifest(args: list[str]) -> None:
    if len(args) < 2:
        sys.exit(__doc__)
    folder, out = Path(args[0]), Path(args[1])
    version = platform = entry = None
    forced, rest = [], args[2:]
    while rest:
        flag = rest.pop(0)
        if flag == "--version" and rest:
            version = rest.pop(0)
        elif flag == "--platform" and rest:
            platform = rest.pop(0)
        elif flag == "--entry" and rest:
            entry = PurePosixPath(rest.pop(0)).as_posix()
        elif flag == "--exec" and rest:
            forced.append(PurePosixPath(rest.pop(0)).as_posix())
        else:
            sys.exit(f"manifest: unknown argument {flag!r}")
    if version is None or not VERSION_RE.fullmatch(version) or version.lower().endswith(VERSION_BAD_ENDS):
        sys.exit(f"manifest: --version {version!r} doesn't match ^v[A-Za-z0-9._-]{{1,63}}$, ends in a letter or digit, or ends in .ok, .tmp or .old")
    if platform not in PLATFORMS:
        sys.exit(f"manifest: --platform {platform!r} isn't one of {', '.join(PLATFORMS)}")
    if not folder.is_dir():
        sys.exit(f"manifest: {folder} isn't a folder")
    files = [f for f in walk(folder) if f != MANIFEST]
    if not files:
        sys.exit(f"manifest: {folder} has no files")
    for rel in files:
        if not path_ok(rel):
            sys.exit(f"manifest: {rel!r} breaks the launcher's path rules")
    # Folders count too: two folders that differ only by case can't both unpack on Windows,
    # and a file can't share a name (ignoring case) with a folder.
    # (stricter than the launcher, which compares whole paths: a build that differs only by a
    # folder's case would unpack wrongly on Windows anyway)
    names = [f.lower() for f in files] + [d.lower() for d in folders_of(files)]
    if len(set(names)) != len(names):
        sys.exit(f"manifest: two paths in {folder} are equal ignoring case, or a file and a folder")
    # the launcher's limits (crates/vox-dist/src/lib.rs), so a release it would refuse fails here
    if len(files) > 20_000:
        sys.exit(f"manifest: {len(files)} files; the launcher takes at most 20,000")
    sizes = {rel: (folder / rel).stat().st_size for rel in files}
    big = [rel for rel, n in sizes.items() if n > 1 << 30]
    if big:
        sys.exit(f"manifest: {big[0]!r} is over 1 GiB, the launcher's limit for one file")
    if sum(sizes.values()) > 4 << 30:
        sys.exit("manifest: the files come to over 4 GiB, the launcher's limit for a version")
    if entry is None or entry not in files:
        sys.exit(f"manifest: --entry {entry!r} isn't a file in {folder}")
    for f in forced:
        if f not in files:
            sys.exit(f"manifest: --exec {f!r}: no such file in {folder}")
    marked = set(forced)
    entries = [
        {
            "path": rel,
            "sha256": sha256(folder / rel),
            "size": (folder / rel).stat().st_size,
            "exec": is_exec(folder, rel, marked) or rel == entry,
        }
        for rel in files
    ]
    doc = {"schema": 1, "version": version, "platform": platform, "entry": entry, "files": entries}
    text = json.dumps(doc, separators=(",", ":"), ensure_ascii=False) + "\n"
    data = text.encode("utf-8")
    if len(data) > 4 << 20:
        sys.exit("manifest: the manifest is over 4 MiB, the launcher's limit")
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(data)
    print(f"manifest: {out} ({len(entries)} files, {version} {platform}, entry {entry})")


def main() -> None:
    if len(sys.argv) < 2 or sys.argv[1] not in ("pack", "sums", "verify", "manifest"):
        sys.exit(__doc__)
    {"pack": cmd_pack, "sums": cmd_sums, "verify": cmd_verify, "manifest": cmd_manifest}[sys.argv[1]](
        sys.argv[2:]
    )


if __name__ == "__main__":
    main()
