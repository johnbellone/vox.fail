#!/usr/bin/env python3
"""The CC0 materials manifest (data/materials/sources.json): read it, check it, write it.

Each entry says where one material's original files come from, their md5 and size, and the
licence we checked. fetch_materials.py and build_materials.py trust this file only after
validate() accepts it, so a bad entry stops the build before any download.

    python3 tools/assets/materials.py            # check the repo's manifest; exit 1 on errors
"""
import json
import math
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "data" / "materials" / "sources.json"

VERSION = 1
# A variant has no files of its own: it shares its base's photo (`of`) and takes its own tint.
SOURCES = {"ambientcg", "polyhaven", "cgbookcase", "sharetextures", "own", "variant"}
# Sources whose licence we check by hand and record in licence_checked.
CHECKED_SOURCES = {"cgbookcase", "sharetextures"}
# Sources fetch_materials.py downloads. Their files need a size above 0, because the download is
# capped at that size; a size of 0 would mean no cap at all.
FETCHED_SOURCES = {"ambientcg", "polyhaven"}
# The largest file the manifest may declare (2 GiB), so no entry can ask for an unbounded download.
MAX_BYTES = 2 << 30
NORMAL_CONVENTIONS = {"gl", "dx"}
# How a material without an emission map gets its glow map (build_materials.maps): "full" glows
# everywhere; "bright" glows where the colour is brightest. Optional; absent means no glow map.
GLOW_MASKS = ("full", "bright")
LICENCE = "CC0-1.0"
# A variant's tint is a multiplier on its base's colour: each channel from 0 to this (2 is a brighter
# tint, 0 a black one). The shader multiplies the colour by it, so a bigger number would blow out.
VARIANT_TINT_MAX = 2.0

REQUIRED = (
    "name",
    "source",
    "asset_id",
    "licence",
    "licence_url",
    "retrieved",
    "files",
    "normal_convention",
    "tileable",
    "overlay",
    "notes",
)
FILE_FIELDS = ("kind", "url", "md5", "bytes")

# Use fullmatch, not match with $: $ also matches before a trailing newline.
NAME_RE = re.compile(r"[a-z0-9_]+")
MD5_RE = re.compile(r"[0-9a-f]{32}")


def load(path=MANIFEST):
    """Read a manifest file. Returns the parsed JSON; it is not validated here."""
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def _is_text(value):
    return isinstance(value, str) and value.strip() != ""


# roughness_mean is the mean the material's roughness map is scaled to (build_materials.maps).
# It is optional; absent means the map keeps the mean of its original.
def roughness_mean_ok(value):
    """True for a finite number above 0 and at most 1: a mean roughness. A bool is an int in Python,
    and a JSON NaN or Infinity is a float that is not finite, so both are refused."""
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return False
    if isinstance(value, float) and not math.isfinite(value):
        return False
    return 0 < value <= 1


def _check_file(where, index, entry, source, errors):
    """Check one item of a material's files list; `where` names the material in messages and
    `source` decides whether the size must be above 0."""
    here = f"{where} file {index}"
    if not isinstance(entry, dict):
        errors.append(f"{here}: not an object")
        return
    for field in FILE_FIELDS:
        if field not in entry:
            errors.append(f"{here}: missing field '{field}'")
    if "kind" in entry and not _is_text(entry["kind"]):
        errors.append(f"{here}: kind must be a non-empty string")
    if "url" in entry and not _is_text(entry["url"]):
        errors.append(f"{here}: url must be a non-empty string")
    if "md5" in entry and not (isinstance(entry["md5"], str) and MD5_RE.fullmatch(entry["md5"])):
        errors.append(f"{here}: md5 must be 32 lowercase hex digits")
    if "bytes" in entry:
        size = entry["bytes"]
        # bool is a subclass of int in Python; a JSON true is not a size.
        if not isinstance(size, int) or isinstance(size, bool) or size < 0 or size > MAX_BYTES:
            errors.append(f"{here}: bytes must be an integer from 0 to {MAX_BYTES}")
        elif isinstance(source, str) and source in FETCHED_SOURCES and size == 0:
            errors.append(f"{here}: bytes must be above 0 for source {source} (the download is capped at it)")


def tint_ok(value):
    """True for a list of three finite numbers, each from 0 to VARIANT_TINT_MAX. A bool is an int in
    Python, and a JSON NaN or Infinity is not finite, so both are refused."""
    if not isinstance(value, list) or len(value) != 3:
        return False
    for c in value:
        if isinstance(c, bool) or not isinstance(c, (int, float)):
            return False
        if isinstance(c, float) and not math.isfinite(c):
            return False
        if not 0 <= c <= VARIANT_TINT_MAX:
            return False
    return True


def rgb_ok(value):
    """True for a list of three integers from 0 to 255 (an sRGB colour). A bool is an int in Python, so it is refused."""
    if not isinstance(value, list) or len(value) != 3:
        return False
    return all(isinstance(c, int) and not isinstance(c, bool) and 0 <= c <= 255 for c in value)


def _check_ore(where, entry, bases, errors):
    """The fields an own ore carries (`of`, `mineral`): build_materials.own_maps lays a vein of `mineral`
    over the photo `of`, so both are needed together, and `of` must be a non-variant material earlier in
    the manifest (the same rule a variant's base follows)."""
    of = entry.get("of")
    if not (isinstance(of, str) and of in bases):
        errors.append(f"{where}: an ore's 'of' must name a non-variant material earlier in the manifest, not {of!r}")
    if not rgb_ok(entry.get("mineral")):
        errors.append(f"{where}: an ore's mineral must be three integers from 0 to 255, not {entry.get('mineral')!r}")


def _check_variant(where, entry, bases, errors):
    """The fields only a variant has (`of`, `tint`), and the rules a variant's own fields must keep.
    `bases` is the set of the non-variant names earlier in the manifest: a variant of anything else
    (an unknown name, or a later material) has no layer to share."""
    of = entry.get("of")
    if not (isinstance(of, str) and of in bases):
        errors.append(f"{where}: a variant's 'of' must name a non-variant material earlier in the manifest, not {of!r}")
    if entry.get("asset_id") != of:
        errors.append(f"{where}: a variant's asset_id must be its base's name {of!r}, not {entry.get('asset_id')!r}")
    if "tint" in entry and not tint_ok(entry["tint"]):
        errors.append(f"{where}: tint must be three numbers from 0 to {VARIANT_TINT_MAX:g}, not {entry['tint']!r}")
    if entry.get("files") != []:
        errors.append(f"{where}: a variant has no files of its own (it shares {of!r}'s)")
    for field in ("glow_mask", "roughness_mean"):
        if field in entry:
            errors.append(f"{where}: a variant has no maps of its own, so {field} does not apply")


def _check_entry(index, entry, names, errors, bases):
    """Check one material. Appends an error string per problem; `names` collects seen names, and
    `bases` the names of the non-variant materials earlier in the manifest."""
    if not isinstance(entry, dict):
        errors.append(f"material {index}: not an object")
        return

    name = entry.get("name")
    where = f"material {index}" + (f" ({name})" if isinstance(name, str) else "")
    for field in REQUIRED:
        if field not in entry:
            errors.append(f"{where}: missing field '{field}'")

    if "name" in entry:
        if not (isinstance(name, str) and NAME_RE.fullmatch(name)):
            errors.append(f"{where}: name must match ^[a-z0-9_]+$")
        elif name in names:
            errors.append(f"{where}: duplicate name '{name}'")
        else:
            names.add(name)

    source = entry.get("source")
    # A non-string source (a list, say) must be reported, not crash the set lookups below.
    if "source" in entry and not (isinstance(source, str) and source in SOURCES):
        errors.append(f"{where}: unknown source {source!r}")

    if "licence" in entry and entry["licence"] != LICENCE:
        errors.append(f"{where}: licence must be {LICENCE!r}, not {entry['licence']!r}")

    for field in ("asset_id", "licence_url", "retrieved"):
        if field in entry and not _is_text(entry[field]):
            errors.append(f"{where}: {field} must be a non-empty string")

    if isinstance(source, str) and source in CHECKED_SOURCES:
        checked = entry.get("licence_checked")
        if not isinstance(checked, dict):
            errors.append(f"{where}: source {source} needs licence_checked {{url, date}}")
        else:
            for field in ("url", "date"):
                if not _is_text(checked.get(field)):
                    errors.append(f"{where}: licence_checked needs a non-empty '{field}'")

    if "normal_convention" in entry and entry["normal_convention"] not in NORMAL_CONVENTIONS:
        errors.append(f"{where}: normal_convention must be 'gl' or 'dx'")

    if "tileable" in entry and not isinstance(entry["tileable"], bool):
        errors.append(f"{where}: tileable must be true or false")

    if "overlay" in entry and entry["overlay"] is not None and not isinstance(entry["overlay"], str):
        errors.append(f"{where}: overlay must be null or a string")

    if "notes" in entry and not isinstance(entry["notes"], str):
        errors.append(f"{where}: notes must be a string")

    if "glow_mask" in entry and entry["glow_mask"] not in GLOW_MASKS:
        errors.append(f"{where}: glow_mask must be one of {', '.join(GLOW_MASKS)}, not {entry['glow_mask']!r}")

    if "roughness_mean" in entry and not roughness_mean_ok(entry["roughness_mean"]):
        errors.append(f"{where}: roughness_mean must be a number above 0 and at most 1, not {entry['roughness_mean']!r}")

    if source == "variant":
        _check_variant(where, entry, bases, errors)
    elif source == "own" and ("of" in entry or "mineral" in entry):
        _check_ore(where, entry, bases, errors)
    elif "of" in entry or "tint" in entry or "mineral" in entry:
        errors.append(f"{where}: 'of' and 'tint' are for a variant only; 'of' and 'mineral' for an own ore only")

    if "files" in entry:
        files = entry["files"]
        if not isinstance(files, list):
            errors.append(f"{where}: files must be a list")
        elif source == "variant":
            pass  # checked by _check_variant: a variant has none
        elif source == "own":
            if files:
                errors.append(f"{where}: source own has no files")
        elif not files:
            errors.append(f"{where}: needs at least one file")
        else:
            for i, f in enumerate(files):
                _check_file(where, i, f, source, errors)


MAX_MATERIALS = 256


def validate(manifest):
    """Return a list of error strings for a parsed manifest. An empty list means valid."""
    errors = []
    if not isinstance(manifest, dict):
        return ["manifest: not an object"]
    if manifest.get("version") != VERSION or isinstance(manifest.get("version"), bool):
        errors.append(f"manifest: version must be {VERSION}, not {manifest.get('version')!r}")
    if "materials" not in manifest:
        errors.append("manifest: missing 'materials'")
        return errors
    materials = manifest["materials"]
    if not isinstance(materials, list):
        errors.append("manifest: materials must be a list")
    elif len(materials) > MAX_MATERIALS:
        # every material (variants too) is a row of the index, and the engine reads at most 256 rows
        # (MAX_ROWS in crates/vox-world/src/materials.rs): refused here, not silently at run time
        errors.append(f"manifest: {len(materials)} materials, at most {MAX_MATERIALS}")
        return errors

    names = set()
    bases = set()
    for i, entry in enumerate(materials):
        _check_entry(i, entry, names, errors, bases)
        # Only a material that checked out can be a base: a bad entry is already an error.
        if isinstance(entry, dict) and entry.get("source") != "variant" and isinstance(entry.get("name"), str):
            bases.add(entry["name"])
    return errors


def write(path, manifest):
    """Write a manifest as JSON: sorted keys, 2-space indent, trailing newline.

    Refuses to write a manifest that validate() rejects, so the file on disk is always usable.
    """
    errors = validate(manifest)
    if errors:
        raise ValueError("invalid materials manifest: " + "; ".join(errors))
    text = json.dumps(manifest, sort_keys=True, indent=2) + "\n"
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def main():
    manifest = load()
    errors = validate(manifest)
    if errors:
        for e in errors:
            print(e, file=sys.stderr)
        return 1
    print(f"{MANIFEST}: {len(manifest['materials'])} materials, valid")
    return 0


if __name__ == "__main__":
    sys.exit(main())
