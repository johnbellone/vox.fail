#!/usr/bin/env python3
"""Maps for one block material: colour, normal, height and roughness at 1024, 512, 256 and 128 px,
made from one original (a CC0 download or loose files), or made from our own noise.

An original is a folder build/materials/originals/<name>/ holding either ambientCG zips (members
ending _Color, _NormalGL or _NormalDX, _Displacement, _Roughness, and optionally _Emission) or
Poly Haven files (_diff_, _nor_gl_ or _nor_dx_, _disp_, _rough_ or _arm_, where the arm map's
green is the roughness). Zips are read in memory. A missing height map is derived from the colour
and a missing roughness map is a constant; both are reported. A dx normal map is flipped to gl. When a material has both normal maps, the gl
one is used and the dx one is reported as not used. A zip's other files (the usdc, blend, mtlx, tres,
a preview and an occlusion map) are skipped.

Each size goes to out/<name>/<size>/{colour,normal,height,rough}.png, plus glow.png when the
material has an emission map or a glow mask. A glow mask (--glow-mask full|bright, or the manifest's
glow_mask field when the flag is not given) makes glow.png where there is no emission map: full is
white, bright lights the brightest colours. An emission map always wins.

    python3 tools/assets/build_materials.py maps --name granite
    python3 tools/assets/build_materials.py maps --name lamp_brass --glow-mask full

A roughness mean (--roughness-mean, a number above 0 and at most 1, or the manifest's roughness_mean
field when the flag is not given) scales the roughness map so its mean is that value, keeping its detail.

    python3 tools/assets/build_materials.py own --name glass_tint --seed 7 --kind tint

The own kinds are noise from build_blocks.py (its fbm, voronoi and ramp), not from any game or photo.
glass, water and fire are build_blocks.py's own tiles: glass keeps its alpha, fire gives a glow map.

    python3 tools/assets/build_materials.py own --name glass_clear --seed 141 --kind glass

An ore lays a mineral vein over a stone photo that is already built. Its `of` and `mineral` come from
the manifest, so build the stone first (maps --name stone_grey). The vein is 16 per cent of the tile.

    python3 tools/assets/build_materials.py own --name coal_ore --seed 501 --kind ore

fallback copies each material's 128 px maps into assets/blocks/materials (the copies the engine
loads first), and index writes data/materials.json, the table the engine reads (one row per material,
in manifest order, from the manifest and blocks.json).

    python3 tools/assets/build_materials.py fallback --name granite
    python3 tools/assets/build_materials.py index

pack builds the engine's packs: per size and format, three KTX2 array textures, colour, normal and
data (one layer per material, in the index's order). A data layer is R height, G roughness, B the
glow mask (the luminance of glow.png, 0 without one) and A 255. Each pack is named by the BLAKE3
hash of its bytes, and packs.json lists them. It needs ctt, b3sum and ktx on the PATH, or in $CTT,
$B3SUM and $KTX (docs/design/block-catalogue-spike-encoder.md has the commands).

    python3 tools/assets/build_materials.py pack [--sizes 1024,512,256,128] [--formats bc,astc,raw]

check reads the manifest, the originals, the index, the fallback maps and blocks.json, and lists
what is wrong: an invalid manifest or a licence other than CC0-1.0, an original whose md5 differs
(an original not downloaded is a note, since it can be fetched), a fallback map missing or not
128 px, and a block naming a material that the manifest or the index does not list. It downloads nothing. credits writes the
credits file (assets/blocks/materials/CREDITS.md): one row per material.

    python3 tools/assets/build_materials.py check
    python3 tools/assets/build_materials.py credits [--out PATH]

fixture builds the engine's test set (P1.9): fix_stone, fix_wood and fix_glow, made from our own
noise, through own maps, fallback, index and a raw 128 pack, into crates/vox-world/testdata/materials/.
It needs the same tools as pack.

    python3 tools/assets/build_materials.py fixture [--out DIR]
"""
import argparse
import io
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path
from urllib.parse import quote, urlsplit

import numpy as np
from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parent))

import build_blocks as bb  # noqa: E402
import fetch_materials  # noqa: E402
import materials  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
ORIGINALS = ROOT / "build" / "materials" / "originals"
MAPS = ROOT / "build" / "materials" / "maps"
FALLBACK_OUT = ROOT / "assets" / "blocks" / "materials"
INDEX_OUT = ROOT / "data" / "materials.json"
BLOCKS = ROOT / "data" / "blocks.json"
# The four maps every material has, and the one that is there only when the material glows.
FALLBACK_KINDS = ("colour", "normal", "height", "rough")
FALLBACK_OPTIONAL = "glow"
FALLBACK_PX = 128
# Values a block in blocks.json does not give. The first five are the serde defaults of BlockDef in
# crates/vox-world/src/blocks.rs (bump 1, relief 0, soak 0, metallic 0, glow 0), so a material with
# no block reads the same here as in the engine (test_materials.py checks relief). BlockDef has
# no tint yet, so untinted (white) is the default until P2.2 adds it.
DEFAULT_BUMP = 1.0
DEFAULT_RELIEF = 0.0
DEFAULT_SOAK = 0.0
DEFAULT_METALLIC = 0.0
DEFAULT_GLOW = 0.0
DEFAULT_TINT = [1.0, 1.0, 1.0]
SIZES = (1024, 512, 256, 128)
# A tile whose opposite edges differ by more than this (on a 0 to 1 scale) may not repeat cleanly.
EDGE_WARN = 0.08
# Roughness used when the original has no roughness map, and for the own kinds.
DEFAULT_ROUGHNESS = 0.8
# A roughness map scaled to a mean (roughness_mean) never goes below this: a perfect mirror (0) would
# reflect every light, so a target under it comes out at the floor.
ROUGHNESS_FLOOR = 0.02
# After the resize the mean is corrected only while it is off by more than this.
MEAN_TOLERANCE = 0.02
# Each blend toward the mean can be partly undone by the clip at 1, so one blend may not be enough
# (a map of mean 0.3 blended to 0.8 comes out near 0.73). The correction stops at MEAN_PASSES.
MEAN_PASSES = 8
# Slope scale for normals made from a height map. Not tuned against the engine yet.
DERIVED_DEPTH = 1.5
# The largest zip member we read (512 MiB uncompressed), so a bad zip cannot exhaust memory.
MAX_MEMBER = 512 << 20
IMAGE_EXT = {".png", ".jpg", ".jpeg", ".webp", ".tif", ".tiff"}
LUMA = np.array([0.299, 0.587, 0.114])
# The own ore's speckle colour: a rusty brown we chose by eye, not taken from any source.
ORE_RGB = (150, 120, 70)
OWN_KINDS = ("stone_noise", "ore_overlay", "tint", "glass", "water", "fire", "ore")
# The roughness of the own kinds that are not the default: the values blocks.json gives their blocks.
OWN_ROUGHNESS = {"glass": 0.05, "water": 0.04, "fire": 1.0}
# Ore: a mineral vein laid over a built stone photo (see _ore_maps). The share of a tile the vein covers,
# the crystal sites per 128 px tile and each crystal's radius in those pixels.
ORE_KIND = "ore"
ORE_COVERAGE = 0.16
ORE_SITES = 90
ORE_RADIUS = 4.5
# How far the vein is blended to the mineral colour, how far it lifts the height, and how much its
# roughness drops (minerals glint).
ORE_BLEND = 0.85
ORE_LIFT = 0.25
ORE_GLINT = 0.4
# The vein's rim is the height step blurred by this many pixels per 128 px of tile (a Gaussian sigma), so the
# rim is the same width in metres at every size. A hard 1 px step would make a razor edge at 1024 px.
ORE_RIM = 1.0

# File-name patterns on the lower-cased stem. The alternatives end before "_" or the end of the
# name, so "_disp" does not match "_displacement" half way. Order matters: first match wins.
PATTERNS = (
    ("normal", "gl", r"_normalgl|_nor_gl"),
    ("normal", "dx", r"_normaldx|_nor_dx"),
    ("height", None, r"_displacement|_disp"),
    ("rough", None, r"_roughness|_rough"),
    ("arm", None, r"_arm"),
    ("emission", None, r"_emission|_emissive"),
    ("colour", None, r"_color|_colour|_diff"),
)


def _say(msg):
    print(msg, file=sys.stderr)


def _check_name(name):
    # The name becomes a folder name, so it must not carry a path.
    if not materials.NAME_RE.fullmatch(name):
        raise ValueError(f"name must match ^[a-z0-9_]+$, not {name!r}")


def classify(stem):
    """The map kind and normal convention for a file stem, or (None, None) if it is no map we use."""
    s = stem.lower()
    for kind, conv, alt in PATTERNS:
        if re.search(rf"(?:{alt})(?:_|$)", s):
            return kind, conv
    return None, None


def _check_member(zip_name, info):
    member = info.filename
    if "/" in member or "\\" in member or ".." in member:
        raise ValueError(f"{zip_name}: refusing member {member!r}, which is not a plain file name")
    if info.file_size > MAX_MEMBER:
        raise ValueError(f"{zip_name}: member {member!r} is {info.file_size} bytes, over {MAX_MEMBER}")


def _from_zip(path, add):
    with zipfile.ZipFile(path) as zf:
        files = [i for i in zf.infolist() if not i.is_dir()]
        # Check every member before reading any, so one bad name refuses the whole zip.
        for info in files:
            _check_member(path.name, info)
        for info in files:
            stem = Path(info.filename)
            if stem.suffix.lower() not in IMAGE_EXT:
                continue
            kind, conv = classify(stem.stem)
            if kind:
                add(kind, conv, f"{path.name}:{info.filename}", zf.read(info))


def _find_inputs(name, originals_dir):
    """Map kind -> (label, bytes, convention) for one material's originals, and notes on what was
    set aside. A material may hold both normal conventions (ambientCG zips do); the gl map is used."""
    folder = Path(originals_dir) / name
    if not folder.is_dir():
        raise FileNotFoundError(f"no originals folder for {name}: {folder}")
    found = {}
    normals = {}

    def add(kind, conv, label, data):
        if kind == "normal":
            if conv in normals:
                raise ValueError(f"{name}: two {conv} normal files, {normals[conv][0]} and {label}")
            normals[conv] = (label, data)
            return
        if kind in found:
            raise ValueError(f"{name}: two {kind} files, {found[kind][0]} and {label}")
        found[kind] = (label, data, None)

    for path in sorted(folder.iterdir()):
        if not path.is_file():
            continue
        if path.suffix.lower() == ".zip":
            _from_zip(path, add)
        elif path.suffix.lower() in IMAGE_EXT:
            kind, conv = classify(path.stem)
            if kind:
                add(kind, conv, path.name, path.read_bytes())

    notes = []
    if normals:
        conv = "gl" if "gl" in normals else "dx"
        label, data = normals[conv]
        found["normal"] = (label, data, conv)
        for other, (other_label, _) in normals.items():
            if other != conv:
                notes.append(f"normal from {label}; {other_label} is not used")
    return found, notes


def _open(data):
    im = Image.open(io.BytesIO(data))
    im.load()
    return im


def _rgb(data):
    return _open(data).convert("RGB")


def _size(data):
    # The header only: Pillow reads the size without decoding the pixels.
    return Image.open(io.BytesIO(data)).size


def _grey(data):
    """One grey plane as float32. 8-bit files come out 0 to 1; 16-bit files are divided by 65535, not
    by their own largest value, so a map keeps its absolute values. convert("L") would clip a 16-bit
    file to 255, so 16-bit files are not converted."""
    im = _open(data)
    if im.mode in ("I", "I;16", "I;16B", "I;16L"):
        return np.asarray(im, dtype=np.float32) / 65535
    if im.mode == "F":
        return np.asarray(im, dtype=np.float32)
    return np.asarray(im.convert("L"), dtype=np.float32) / 255


def _height(data):
    """A height map as floats, scaled to the full range 0 to 1 (16-bit sources keep their steps)."""
    return bb.norm(_grey(data))


def _normal(data, conv):
    """A normal map as unit-scale vectors in gl convention (green up the image)."""
    arr = np.asarray(_rgb(data), dtype=np.float32) / 255 * 2 - 1
    if conv == "dx":
        # DirectX normal maps point green down; flip it so every map here is gl.
        arr[..., 1] *= -1
    return arr


def _unit(v):
    """Scale vectors to unit length. A zero vector becomes straight up (z), not NaN."""
    length = np.sqrt((v * v).sum(axis=-1, keepdims=True))
    short = length[..., 0] < 1e-6
    out = v / np.maximum(length, 1e-6)
    out[short] = (0.0, 0.0, 1.0)
    return out


def _encode(n):
    return np.clip(np.round((n * 0.5 + 0.5) * 255), 0, 255).astype(np.uint8)


def _resize(arr, size):
    """Lanczos resize of one float plane (float32 inside PIL, so no 8-bit rounding of heights)."""
    im = Image.fromarray(np.asarray(arr, dtype=np.float32))
    return np.asarray(im.resize((size, size), Image.LANCZOS), dtype=np.float64)


def _resize_rgb(arr, size):
    return np.stack([_resize(arr[..., c], size) for c in range(3)], axis=-1)


def _resize_wrap(arr, size):
    """Resize a square plane that repeats (a tile) so the result still repeats. The resize sees three copies
    of the plane and keeps the middle one; a plain resize would not wrap, so the edges would not meet."""
    big = _resize(np.tile(np.asarray(arr, dtype=np.float32), (3, 3)), 3 * size)
    return big[size:2 * size, size:2 * size]


def _wrap_blur(plane, sigma):
    """A Gaussian blur (sigma in pixels) that wraps at the edges, done as a circular convolution with an FFT,
    so a blurred tile still repeats. The mean is kept."""
    f = np.fft.fftfreq(plane.shape[0])
    fy, fx = np.meshgrid(f, f, indexing="ij")
    kernel = np.exp(-2 * np.pi ** 2 * sigma ** 2 * (fx * fx + fy * fy))
    return np.fft.ifft2(np.fft.fft2(plane) * kernel).real


def _depth(size):
    """The slope scale for one size. A height plane changes less per pixel as the size grows, so the
    depth grows with it; one surface then gets the same normals at every size, not flatter ones at 1024."""
    return DERIVED_DEPTH * size / 128


def _sobel_slope(h, depth):
    """The slope of a height plane (0 to 1) as gl normal tilts (x, y), scaled by depth and NOT normalised, so a
    caller can add it to another normal before it renormalises. A wrapping 3 x 3 Sobel filter keeps the
    tile's edges agreeing. x points right, y down the rows."""

    def at(dy, dx):
        return np.roll(np.roll(h, -dy, axis=0), -dx, axis=1)

    gx = (at(-1, 1) + 2 * at(0, 1) + at(1, 1)) - (at(-1, -1) + 2 * at(0, -1) + at(1, -1))
    gy = (at(1, -1) + 2 * at(1, 0) + at(1, 1)) - (at(-1, -1) + 2 * at(-1, 0) + at(-1, 1))
    # The Sobel sum weighs 8 pixels' differences; divide by 8 for a plain slope.
    return -gx * depth / 8, gy * depth / 8


def _sobel_normal(h, depth):
    """A gl normal map from a height plane (0 to 1), with a wrapping 3 x 3 Sobel filter so that
    the normals of a tile agree at its edges. x points right, y down the rows."""
    sx, sy = _sobel_slope(h, depth)
    return _unit(np.stack([sx, sy, np.ones_like(h)], axis=-1))


def edge_difference(rgb):
    """Mean absolute difference across a tile's seams, 0 to 1: the left column against the right,
    and the top row against the bottom, averaged. A tile that repeats cleanly scores near 0."""
    a = np.asarray(rgb, dtype=np.float64)
    return float((np.abs(a[:, 0] - a[:, -1]).mean() + np.abs(a[0] - a[-1]).mean()) / 2)


def _write(folder, file_name, arr):
    path = folder / file_name
    Image.fromarray(arr).save(path, format="PNG")
    return str(path)


def _warn_edges(name, edge):
    if edge > EDGE_WARN:
        _say(f"warning: {name}: colour edges differ by {edge:.3f} (over {EDGE_WARN}); it may not tile")


def _toward_mean(plane, target):
    """Scale a roughness plane so its mean is target: plane * target / mean, clipped to the floor and 1.
    A plane with no roughness at all (mean 0) cannot be scaled, so it becomes the target everywhere."""
    m = float(plane.mean())
    if m <= 0:
        return np.full(plane.shape, target, dtype=np.float64)
    return np.clip(plane * (target / m), ROUGHNESS_FLOOR, 1.0)


def _correct_mean(plane, target):
    """Blend toward target again, up to MEAN_PASSES times, while the mean is off by more than MEAN_TOLERANCE."""
    for _ in range(MEAN_PASSES):
        if abs(float(plane.mean()) - target) <= MEAN_TOLERANCE:
            break
        plane = _toward_mean(plane, target)
    return plane


def maps(name, originals_dir=ORIGINALS, out_dir=MAPS, sizes=SIZES, glow_mask=None, roughness_mean=None):
    """Build one material's maps from its originals. Returns a report: name, sources (map kind ->
    file), notes (what was derived or constant), edge_diff (the seams' difference, measured on the
    largest size), roughness_mean (the target, or None) and written (the PNG paths). glow_mask is None,
    "full" or "bright" (see the module docstring); it applies only when the originals have no emission
    map. roughness_mean is None or a number above 0 and at most 1: the roughness map is scaled to that
    mean (detail kept) before it is resized, and once more after the resize if the mean is still off."""
    _check_name(name)
    sizes = tuple(sizes)
    if glow_mask is not None and glow_mask not in materials.GLOW_MASKS:
        raise ValueError(f"{name}: glow_mask must be one of {', '.join(materials.GLOW_MASKS)}, not {glow_mask!r}")
    if roughness_mean is not None and not materials.roughness_mean_ok(roughness_mean):
        raise ValueError(f"{name}: roughness_mean must be a number above 0 and at most 1, not {roughness_mean!r}")
    found, notes = _find_inputs(name, originals_dir)
    if "colour" not in found:
        raise ValueError(f"{name}: no colour map in {Path(originals_dir) / name}")

    colour = _rgb(found["colour"][1])
    if colour.size[0] != colour.size[1]:
        raise ValueError(f"{name}: colour map is {colour.size[0]} by {colour.size[1]}, not square")
    # Every other map must be the colour map's size: a map of another shape would be squashed to fit.
    for kind in ("height", "rough", "arm", "normal", "emission"):
        if kind in found:
            label, data = found[kind][0], found[kind][1]
            sw, sh = _size(data)
            if (sw, sh) != colour.size:
                raise ValueError(
                    f"{name}: {label} is {sw} by {sh}, not the colour map's "
                    f"{colour.size[0]} by {colour.size[1]}"
                )

    height = _height(found["height"][1]) if "height" in found else None
    if height is None:
        notes.append("height derived from the colour's luminance")

    rough = None
    if "rough" in found:
        rough = _grey(found["rough"][1])
    elif "arm" in found:
        # Poly Haven's arm map packs occlusion, roughness and metal in R, G and B.
        rough = np.asarray(_rgb(found["arm"][1]), dtype=np.float32)[..., 1] / 255
        notes.append("roughness from the arm map's green")
    else:
        notes.append(f"roughness {DEFAULT_ROUGHNESS} constant")
    if roughness_mean is not None:
        if rough is None:
            # No map to scale: the target is the whole map, at the same size as the colour.
            rough = np.full((colour.size[1], colour.size[0]), DEFAULT_ROUGHNESS)
        # The first pass is at the original's size, before the resize to each size below.
        rough = _toward_mean(rough, roughness_mean)
        notes.append(f"roughness mean set to {roughness_mean}")

    normal = None
    if "normal" in found:
        _, data, conv = found["normal"]
        normal = _normal(data, conv)
    else:
        notes.append("normal derived from height")

    glow = _rgb(found["emission"][1]) if "emission" in found else None
    glow_range = None
    if glow is not None and glow_mask is not None:
        notes.append(f"glow mask {glow_mask} ignored: the originals have an emission map")
    elif glow is None and glow_mask == "full":
        notes.append("glow mask full: white")
    elif glow is None and glow_mask == "bright":
        # The ramp is set on the largest size and used at every size, so the sizes agree on what glows.
        top = max(sizes)
        top_lum = (np.asarray(colour.resize((top, top), Image.LANCZOS), dtype=np.float64) / 255.0) @ LUMA
        glow_range = tuple(float(v) for v in np.percentile(top_lum, [70, 90]))
        notes.append(
            f"glow mask bright: lit from luminance {glow_range[0]:.3f} to {glow_range[1]:.3f} "
            "(70th to 90th percentile)"
        )

    edge = 0.0
    written = []
    for size in sizes:
        folder = Path(out_dir) / name / str(size)
        folder.mkdir(parents=True, exist_ok=True)

        # Colour is resized as the sRGB values the file stores. Averaging in linear light would be
        # more exact; it is not done.
        col_img = colour.resize((size, size), Image.LANCZOS)
        col = np.asarray(col_img, dtype=np.uint8)
        if size == max(sizes):
            edge = edge_difference(col / 255.0)

        if height is not None:
            h = bb.norm(np.clip(_resize(height, size), 0, 1))
        else:
            # Blurred luminance: the blur radius grows with the size so the bumps keep their scale.
            lum = (col / 255.0) @ LUMA
            h = bb.norm(bb.blur(lum, 2 * max(1, size // 128)))

        if rough is not None:
            r = np.clip(_resize(rough, size), 0, 1)
            if roughness_mean is not None:
                # The resize and the clip can move the mean; blending again brings it back.
                r = _correct_mean(r, roughness_mean)
        else:
            r = np.full((size, size), DEFAULT_ROUGHNESS)

        if normal is not None:
            n = _unit(_resize_rgb(normal, size))
        else:
            n = _sobel_normal(h, _depth(size))

        written.append(_write(folder, "colour.png", col))
        written.append(_write(folder, "normal.png", _encode(n)))
        written.append(_write(folder, "height.png", np.round(h * 255).astype(np.uint8)))
        written.append(_write(folder, "rough.png", np.round(r * 255).astype(np.uint8)))
        if glow is not None:
            written.append(_write(folder, "glow.png", np.asarray(glow.resize((size, size), Image.LANCZOS), dtype=np.uint8)))
        elif glow_mask == "full":
            written.append(_write(folder, "glow.png", np.full((size, size, 3), 255, dtype=np.uint8)))
        elif glow_mask == "bright":
            # A smooth ramp from the 70th to the 90th percentile of luminance: 0 below, 255 above.
            lo, hi = glow_range
            lum = (col / 255.0) @ LUMA
            ramp = np.clip((lum - lo) / max(hi - lo, 1e-9), 0, 1)
            g = np.round(ramp * 255).astype(np.uint8)
            written.append(_write(folder, "glow.png", np.repeat(g[..., None], 3, axis=-1)))

    for note in notes:
        _say(f"{name}: {note}")
    _warn_edges(name, edge)
    return {
        "name": name,
        "sources": {kind: label for kind, (label, _, _) in found.items()},
        "notes": notes,
        "edge_diff": edge,
        "roughness_mean": roughness_mean,
        "written": written,
    }


# ---------------------------------------------------------------- own maps (from noise)


def _own_stone(seed):
    base = bb.fbm(seed, 1.8)
    fine = bb.fbm(seed + 1, 0.9)
    f1, f2, _ = bb.voronoi(seed + 2, 40)
    # Near a cell's edge (f2 close to f1) the stone has a joint: darker in colour, lower in height.
    seam = np.clip(1 - (f2 - f1) / 2.5, 0, 1)
    t = base * 0.6 + fine * 0.4
    rgb = bb.ramp(t, [(0, (70, 70, 68)), (0.5, (120, 118, 112)), (1, (165, 160, 150))])
    rgb = rgb * (1 - 0.5 * seam[..., None])
    h = bb.norm(t - 0.5 * seam)
    return rgb, h


def _own_ore(seed):
    rgb, h = _own_stone(seed)
    f1, _, cell = bb.voronoi(seed + 3, 24)
    chosen = bb.rng(seed + 4).random(24) < 0.35
    # Soft spots, only in the chosen cells; zero everywhere else.
    spot = np.clip(1 - f1 / 3.0, 0, 1) * chosen[cell]
    rgb = rgb * (1 - spot[..., None]) + np.array(ORE_RGB) / 255 * spot[..., None]
    return rgb, bb.norm(h + 0.5 * spot)


def _own_tint(seed):
    t = bb.fbm(seed, 2.2)
    # Near white with a faint variation: a tint multiplies what is behind it.
    rgb = (0.92 + 0.08 * t)[..., None] * np.ones(3)
    return rgb, t


def _own_glass(seed):
    # Glass keeps its alpha: the colour map is the only place the block's see-through lives.
    rgb, h, alpha = bb.glass(seed)
    return rgb, h, alpha


def _own_water(seed):
    # Water's own alpha (0.72 in build_blocks) is not kept; only glass carries alpha in its colour.
    rgb, h, _ = bb.water(seed)
    return rgb, h


def _own_fire(seed):
    # Fire's glow is its flame shape: the data map's B channel lights the bright middle of the flame.
    rgb, h, _, glow = bb.fire(seed)
    return rgb, h, None, glow


OWN_MAKERS = {"stone_noise": _own_stone, "ore_overlay": _own_ore, "tint": _own_tint,
              "glass": _own_glass, "water": _own_water, "fire": _own_fire}


def _ore_field(seed):
    """The vein's field at the tile size, 0 to 1: a small disc round each crystal site, weighted by a smooth
    cluster noise so the crystals gather in clusters. _ore_mask thresholds it, which gives crisp rims."""
    f1, _, _ = bb.voronoi(seed + 3, ORE_SITES)
    crystal = np.clip(1 - f1 / ORE_RADIUS, 0, 1)
    cluster = bb.norm(bb.fbm(seed + 4, 1.6))
    return crystal * (0.2 + cluster)


def _ore_mask(seed, size):
    """The vein at one size: 1 where the field is among the top ORE_COVERAGE, else 0. The field is made at
    128 px and resized with a wrapping resize, so every size shows the same veins and a vein that crosses a
    tile's edge still meets itself; the threshold is taken at each size so the coverage holds there too."""
    field = _resize_wrap(_ore_field(seed), size)
    t = np.quantile(field, 1 - ORE_COVERAGE)
    return (field >= t).astype(np.float64)


def _ore_maps(name, seed, of, mineral, base_dir, out_dir, sizes):
    """An ore: the built stone `of` (its maps under base_dir/<of>/<size>/) with a mineral vein laid over it.
    Colour is the stone's, blended toward `mineral` inside the vein and lit by the stone's luminance so the
    vein looks embedded. Height rises where the vein is, the normal takes the vein's slope, and the
    roughness drops where it is. The same seed, base and mineral give the same bytes."""
    if not (isinstance(of, str) and of):
        raise ValueError(f"{name}: an ore needs 'of', the stone it lies in")
    if not materials.rgb_ok(mineral):
        raise ValueError(f"{name}: an ore's mineral must be three integers from 0 to 255, not {mineral!r}")
    _check_name(of)
    mineral_rgb = np.array(mineral, dtype=np.float64) / 255
    written = []
    for size in sizes:
        base = Path(base_dir) / of / str(size)
        for kind in ("colour", "normal", "height", "rough"):
            if not (base / f"{kind}.png").is_file():
                raise ValueError(f"{name}: base {of} has no {kind}.png at {size} px in {base}; build the base first")
        rgb = _read_map(base / "colour.png", size, "RGB") / 255
        n0 = _read_map(base / "normal.png", size, "RGB") / 255 * 2 - 1
        h = _read_map(base / "height.png", size, "L").astype(np.float64) / 255
        r = _read_map(base / "rough.png", size, "L").astype(np.float64) / 255

        m = _ore_mask(seed, size)
        lum = rgb @ LUMA
        # The stone's luminance shades the mineral, so a dark stone gives a dark vein.
        lit = np.clip(mineral_rgb * (0.5 + lum[..., None]), 0, 1)
        k = (ORE_BLEND * m)[..., None]
        col = rgb * (1 - k) + lit * k
        h1 = np.clip(h + ORE_LIFT * m, 0, 1)
        # The slope is the height the vein adds (ORE_LIFT * m), blurred so the rim has the same width in metres
        # at every size; the depth grows with the size to match, so the rim's tilt is the same too.
        rim = _wrap_blur(ORE_LIFT * m, ORE_RIM * size / 128)
        sx, sy = _sobel_slope(rim, _depth(size))
        # The vein's slope tilts the stone's normal sideways; z stays, and the result is renormalised.
        n1 = _unit(np.stack([n0[..., 0] + sx, n0[..., 1] + sy, n0[..., 2]], axis=-1))
        r1 = r * (1 - ORE_GLINT * m)

        folder = Path(out_dir) / name / str(size)
        folder.mkdir(parents=True, exist_ok=True)
        written.append(_write(folder, "colour.png", np.round(np.clip(col, 0, 1) * 255).astype(np.uint8)))
        written.append(_write(folder, "normal.png", _encode(n1)))
        written.append(_write(folder, "height.png", np.round(h1 * 255).astype(np.uint8)))
        written.append(_write(folder, "rough.png", np.round(r1 * 255).astype(np.uint8)))
    return {"name": name, "kind": ORE_KIND, "seed": int(seed), "of": of, "mineral": list(mineral),
            "written": written}


def own_maps(name, seed, kind, out_dir=MAPS, sizes=SIZES, of=None, mineral=None, base_dir=MAPS):
    """Make one material from our own noise, the same layout as maps(). The noise is made at
    build_blocks' tile size (128 px) and resized up for the larger sizes, so the larger colour and
    height maps are smooth, not sharp. The same seed and kind give the same bytes. A maker may also
    return an alpha plane (the colour map becomes RGBA) and a glow plane (written as glow.png).
    Kind ore is the exception: it lays a vein over the built material `of` (read from base_dir) in
    `mineral` colour, so it needs both."""
    _check_name(name)
    if kind not in OWN_KINDS:
        raise ValueError(f"kind must be one of {', '.join(OWN_KINDS)}, not {kind!r}")
    if kind == ORE_KIND:
        return _ore_maps(name, int(seed), of, mineral, base_dir, out_dir, sizes)
    rgb, h0, alpha, glow = (list(OWN_MAKERS[kind](int(seed))) + [None, None])[:4]
    rgb8 = np.round(np.clip(rgb, 0, 1) * 255).astype(np.uint8)
    if alpha is not None:
        rgb8 = np.dstack([rgb8, np.round(np.clip(alpha, 0, 1) * 255).astype(np.uint8)])
    rough_value = OWN_ROUGHNESS.get(kind, DEFAULT_ROUGHNESS)
    written = []
    for size in sizes:
        folder = Path(out_dir) / name / str(size)
        folder.mkdir(parents=True, exist_ok=True)
        col = np.asarray(Image.fromarray(rgb8).resize((size, size), Image.LANCZOS), dtype=np.uint8)
        h = bb.norm(np.clip(_resize(h0, size), 0, 1))
        n = _sobel_normal(h, _depth(size))
        rough = np.full((size, size), round(rough_value * 255), dtype=np.uint8)
        written.append(_write(folder, "colour.png", col))
        written.append(_write(folder, "normal.png", _encode(n)))
        written.append(_write(folder, "height.png", np.round(h * 255).astype(np.uint8)))
        written.append(_write(folder, "rough.png", rough))
        if glow is not None:
            g = np.round(np.clip(_resize(glow, size), 0, 1) * 255).astype(np.uint8)
            written.append(_write(folder, "glow.png", g))
    return {"name": name, "kind": kind, "seed": int(seed), "written": written}


def fallback(name, maps_dir=MAPS, out_dir=FALLBACK_OUT):
    """Copy one material's 128 px maps to out_dir/<name>.<kind>.png. The files are re-encoded with
    optimize=True so the same input gives the same bytes. Returns the paths written."""
    _check_name(name)
    src_dir = Path(maps_dir) / name / str(FALLBACK_PX)
    for kind in FALLBACK_KINDS:
        if not (src_dir / f"{kind}.png").is_file():
            raise FileNotFoundError(f"{name}: no {kind}.png at {FALLBACK_PX} px in {src_dir}")
    kinds = list(FALLBACK_KINDS)
    if (src_dir / f"{FALLBACK_OPTIONAL}.png").is_file():
        kinds.append(FALLBACK_OPTIONAL)

    out = Path(out_dir)
    out.mkdir(parents=True, exist_ok=True)
    written = []
    for kind in kinds:
        with Image.open(src_dir / f"{kind}.png") as im:
            im.load()
            if im.size != (FALLBACK_PX, FALLBACK_PX):
                raise ValueError(f"{name}: {kind}.png is {im.size[0]} by {im.size[1]}, not {FALLBACK_PX}")
            dst = out / f"{name}.{kind}.png"
            im.save(dst, format="PNG", optimize=True)
        written.append(str(dst))
    return written


def _linear_average(path):
    """The mean colour of an sRGB image in linear light: each 8-bit value goes through the exact sRGB
    curve first, then the pixels are averaged. Averaging the stored values would come out too dark."""
    arr = np.asarray(Image.open(path).convert("RGB"), dtype=np.float64) / 255
    lin = np.where(arr <= 0.04045, arr / 12.92, ((arr + 0.055) / 1.055) ** 2.4)
    return [round(float(v), 6) for v in lin.mean(axis=(0, 1))]


# The block fields that can name a material: `material`, and the faces. A face may name a material
# as well as a legacy tile; only names in the manifest are materials, so the others match nothing here.
NAMING_FIELDS = ("material", "top", "side", "bottom", "side_covered")
# The faces of NAMING_FIELDS: check() requires them to name materials once a block has a `material`.
FACE_FIELDS = NAMING_FIELDS[1:]


def _naming_blocks(name, blocks):
    """The blocks that name this material in any NAMING_FIELDS: first those whose own `material` it is
    (in blocks.json order), then those that name it only on a face. So dirt's row takes the dirt
    block's values, not grass's, whose sides use dirt's material. A block is listed once however
    many of its fields name it."""
    own = [b for b in blocks if isinstance(b, dict) and b.get("material") == name]
    faces = [b for b in blocks if isinstance(b, dict) and b.get("material") != name
             and any(b.get(k) == name for k in NAMING_FIELDS)]
    return own + faces


def _row_values(block, name):
    """The values a material's row takes from one block (the defaults for any it lacks). Every naming
    block is read this way, so a bad number is refused whichever block holds it."""
    return {
        "tint": _tint(block, name),
        "bump": _number(block, "bump", DEFAULT_BUMP, name),
        "relief": _number(block, "relief", DEFAULT_RELIEF, name),
        "soak": _number(block, "soak", DEFAULT_SOAK, name),
        "metallic": _number(block, "metallic", DEFAULT_METALLIC, name),
        "glow": _number(block, "glow", DEFAULT_GLOW, name),
    }


def _finite(v):
    """True for a finite JSON number. JSON allows NaN and Infinity, a bool is an int in Python, and a
    very long integer does not convert to a float (math.isfinite raises), so all three are refused."""
    if isinstance(v, bool) or not isinstance(v, (int, float)):
        return False
    try:
        return math.isfinite(v)
    except OverflowError:
        return False


def _number(block, key, default, name):
    """A numeric field of a block, or the default if the block lacks it."""
    if key not in block:
        return default
    v = block[key]
    if not _finite(v):
        raise ValueError(f"{name}: {key} must be a finite number in blocks.json, not {v!r}")
    return float(v)


def _tint(block, name):
    """The block's optional tint: three finite numbers, or the default untinted colour."""
    if "tint" not in block:
        return list(DEFAULT_TINT)
    t = block["tint"]
    if not isinstance(t, list) or len(t) != 3 or not all(_finite(c) for c in t):
        raise ValueError(f"{name}: tint must be three finite numbers in blocks.json, not {t!r}")
    return [float(c) for c in t]


def index(manifest, blocks_json=BLOCKS, maps_dir=MAPS, out_path=INDEX_OUT):
    """Write the material table: {"version": 1, "materials": [row, ...]}, one row per material in
    manifest order, variants included. A row's `slot` is its position. Its `layer` is the array layer
    of its photo: the non-variants take 0, 1, ... in their own order, and a variant takes its base's
    layer. A variant's row has `of` (its base's name); the other rows have no `of`. `manifest` is a
    parsed manifest or a path to one; `blocks_json` is a path or a parsed blocks file. The average
    colour is read from the 128 px colour map under maps_dir (a variant's is its base's). Returns the
    dict written."""
    if isinstance(manifest, (str, Path)):
        manifest = materials.load(Path(manifest))
    errors = materials.validate(manifest)
    if errors:
        raise ValueError("invalid materials manifest: " + "; ".join(errors))
    if isinstance(blocks_json, (str, Path)):
        blocks_json = json.loads(Path(blocks_json).read_text(encoding="utf-8"))
    blocks = blocks_json.get("blocks", [])

    rows = []
    layer_of = {}
    for slot, entry in enumerate(manifest["materials"]):
        name = entry["name"]
        _check_name(name)
        # validate() has checked that a variant's base is a non-variant earlier in the manifest.
        variant = entry["source"] == "variant"
        if variant:
            base = entry["of"]
            layer = layer_of[base]
            photo = base
        else:
            layer = len(layer_of)
            layer_of[name] = layer
            photo = name
        # The row takes its values from the first naming block in blocks.json order. A later block that
        # names the same material may disagree; that is worth a warning, not an error, because the first
        # block still decides the row.
        naming = _naming_blocks(name, blocks)
        if not naming:
            _say(f"{name}: no block names this material; the defaults are used")
            values = [_row_values({}, name)]
        else:
            values = [_row_values(b, name) for b in naming]
        for later, later_values in zip(naming[1:], values[1:]):
            differ = [k for k in values[0] if later_values[k] != values[0][k]]
            if differ:
                _say(f"warning: {name}: blocks {naming[0].get('name')!r} and {later.get('name')!r} disagree "
                     f"on {', '.join(differ)}; the row uses {naming[0].get('name')!r}'s")
        # A variant's tint is its manifest tint when it has one (it applies after the blocks' disagreement
        # check, which is about the blocks only); else the first naming block's, as for any row.
        if variant and "tint" in entry:
            values[0]["tint"] = [float(c) for c in entry["tint"]]
        colour = Path(maps_dir) / photo / str(FALLBACK_PX) / "colour.png"
        if not colour.is_file():
            raise FileNotFoundError(f"{photo}: no {FALLBACK_PX} px colour map at {colour}")
        row = {
            "name": name,
            "layer": layer,
            "slot": slot,
            **values[0],
            # the far field draws a block in its average colour, so the tint the shader multiplies in
            # (linear) is in the average too: a red variant looks red from far off as well
            "average": [round(a * t, 6) for a, t in zip(_linear_average(colour), values[0]["tint"])],
        }
        if variant:
            row["of"] = base
        rows.append(row)

    table = {"version": 1, "materials": rows}
    path = Path(out_path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(table, sort_keys=True, indent=2) + "\n", encoding="utf-8")
    return table


# Packs. A pack is one KTX2 array texture per (size, format, map): colour, normal and data. The data
# map is one RGBA image (R height, G roughness, B glow mask, A 255), linear in every format; its
# colour arguments are the same as the normal map's (the spike's commands, checked with Bevy).
PACK_SIZES = (1024, 512, 256, 128)
PACK_FORMATS = ("bc", "astc", "raw")
PACK_MAPS = ("colour", "normal", "data")
ENCODINGS = {
    "bc": {
        "colour": ["-f", "bc7", "--output-color-space", "srgb"],
        "normal": ["-f", "bc5", "--input-color-space", "linear"],
        "data": ["-f", "bc7", "--input-color-space", "linear"],
    },
    "astc": {
        "colour": ["-f", "astc_4x4", "--output-color-space", "srgb"],
        "normal": ["-f", "astc_4x4", "--input-color-space", "linear"],
        "data": ["-f", "astc_4x4", "--input-color-space", "linear"],
    },
    "raw": {
        "colour": ["-f", "r8g8b8a8_unorm", "--output-color-space", "srgb"],
        "normal": ["-f", "r8g8_unorm"],
        "data": ["-f", "r8g8b8a8_unorm", "--input-color-space", "linear"],
    },
}
# wgpu's default max_texture_array_layers: an array holds at most this many materials.
PACK_MAX_LAYERS = 256
# Workers assets are capped at 25 MiB per file; R2 is not (allow_big keeps a bigger file anyway).
PACK_MAX_BYTES = 25 << 20
PACK_VERSION = 1
PACKS_OUT = ROOT / "build" / "materials" / "packs"
TOOLS = (("CTT", "ctt"), ("B3SUM", "b3sum"), ("KTX", "ktx"))


def find_tool(env, name):
    """The path of a tool: $ENV if it is set (a path or a name on the PATH), else `name` on the PATH.
    Raises ValueError with a pointer to the install note if it is not found."""
    given = os.environ.get(env, "").strip()
    found = shutil.which(given or name)
    if not found:
        where = f"${env}={given!r}" if given else "the PATH"
        raise ValueError(
            f"{name} not found on {where}; install it (docs/design/block-catalogue-spike-encoder.md) "
            f"or set {env}"
        )
    return found


def _tools():
    return {name: find_tool(env, name) for env, name in TOOLS}


def _pack_rows(index_path):
    """The base rows of a material table (data/materials.json), checked: names are valid and unique,
    the bases' layers are 0, 1, ... in row order, and each variant has its base's layer. Returns the
    base rows in layer order. Packs and the fallback arrays hold these only: a variant has no maps."""
    table = json.loads(Path(index_path).read_text(encoding="utf-8"))
    if not isinstance(table, dict) or table.get("version") != 1 or not isinstance(table.get("materials"), list):
        raise ValueError(f"{index_path}: not a version 1 material table")
    rows = table["materials"]
    seen = set()
    bases = {}
    for i, row in enumerate(rows):
        if not isinstance(row, dict) or not isinstance(row.get("name"), str):
            raise ValueError(f"{index_path}: row {i} has no name")
        name = row["name"]
        _check_name(name)
        if name in seen:
            raise ValueError(f"{index_path}: {name} is listed twice")
        seen.add(name)
        if "of" in row:
            continue
        if row.get("layer") != len(bases):
            raise ValueError(f"{index_path}: {name} is base number {len(bases)} but says layer {row.get('layer')!r}")
        bases[name] = row
    for row in rows:
        if "of" in row and bases.get(row["of"], {}).get("layer") != row.get("layer"):
            raise ValueError(f"{index_path}: variant {row['name']} says layer {row.get('layer')!r}, "
                             f"not its base {row['of']!r}'s")
    return list(bases.values())


def encode_array(tools, encoding, inputs, out_path, label):
    """Encode the input PNGs, in order, as the layers of one KTX2 array with mips and Zstandard, then
    check the file with `ktx validate`. ctt's progress lines are dropped; a failure is raised with
    the tool's own message."""
    cmd = [tools["ctt"], *encoding, "--mipmap", "--zstd", "-o", str(out_path), *map(str, inputs)]
    run = subprocess.run(cmd, capture_output=True, text=True)
    if run.returncode != 0:
        raise ValueError(f"ctt failed on {label} ({run.returncode}): {(run.stderr or run.stdout).strip()}")
    check = subprocess.run([tools["ktx"], "validate", str(out_path)], capture_output=True, text=True)
    if check.returncode != 0:
        raise ValueError(f"ktx validate rejects {label}: {(check.stdout + check.stderr).strip()}")


def blake3_hex(tools, path):
    """The full 64-digit BLAKE3 hash of a file, from b3sum."""
    run = subprocess.run([tools["b3sum"], "--no-names", str(path)], capture_output=True, text=True)
    if run.returncode != 0:
        raise ValueError(f"b3sum failed on {path}: {run.stderr.strip()}")
    words = run.stdout.split()
    if not words or not re.fullmatch(r"[0-9a-f]{64}", words[0]):
        raise ValueError(f"b3sum printed {run.stdout!r} for {path}")
    return words[0]


def _read_map(path, size, mode):
    """A map file as a numpy array in `mode` ("L" or "RGB"), or ValueError if it is not size by size."""
    with Image.open(path) as im:
        im.load()
        if im.size != (size, size):
            raise ValueError(f"{path} is {im.size[0]} by {im.size[1]}, not {size} by {size}")
        return np.asarray(im.convert(mode), dtype=np.float64 if mode == "RGB" else np.uint8)


def _rgba_copy(src, dst):
    """src as an RGBA PNG at dst (an image already RGBA is copied as it is decoded), deterministic."""
    with Image.open(src) as im:
        im.convert("RGBA").save(dst, optimize=True)
    return Path(dst)


def data_image(name, size, maps_dir, out_path):
    """Write one material's data map at one size to out_path, an RGBA PNG: R height, G roughness, B the
    glow mask, A 255. The glow mask is the luminance of the material's glow.png (LUMA, the same weights
    as the grey conversion elsewhere), or 0 when it has none, so a material that does not glow has
    B all zero. Returns out_path."""
    folder = Path(maps_dir) / name / str(size)
    for kind in ("height", "rough"):
        if not (folder / f"{kind}.png").is_file():
            raise ValueError(f"no {kind}.png at {size} px for {name}: {folder / (kind + '.png')}")
    height = _read_map(folder / "height.png", size, "L")
    rough = _read_map(folder / "rough.png", size, "L")
    glow = np.zeros((size, size), dtype=np.uint8)
    if (folder / "glow.png").is_file():
        rgb = _read_map(folder / "glow.png", size, "RGB")
        glow = np.clip(np.round(rgb @ LUMA), 0, 255).astype(np.uint8)
    out = np.empty((size, size, 4), dtype=np.uint8)
    out[..., 0] = height
    out[..., 1] = rough
    out[..., 2] = glow
    out[..., 3] = 255
    Image.fromarray(out, mode="RGBA").save(out_path, format="PNG")
    return out_path


def pack(index_path=INDEX_OUT, maps_dir=MAPS, out_dir=PACKS_OUT, sizes=PACK_SIZES,
         formats=PACK_FORMATS, allow_big=False):
    """Build every pack: for each size and format, one array per map, named <blake3>.ktx2 in out_dir,
    then packs.json (sorted by size, format, map). The layer limit is checked before any encoding.
    A pack over 25 MiB is an error unless allow_big, when it is a warning. Returns the manifest."""
    sizes = tuple(sizes)
    formats = tuple(formats)
    for s in sizes:
        if s not in SIZES:
            raise ValueError(f"size {s} is not one of {', '.join(map(str, SIZES))}")
    if len(set(sizes)) != len(sizes) or len(set(formats)) != len(formats):
        raise ValueError("sizes and formats must not repeat")
    for f in formats:
        if f not in ENCODINGS:
            raise ValueError(f"format must be one of {', '.join(PACK_FORMATS)}, not {f!r}")

    rows = _pack_rows(index_path)
    if len(rows) > PACK_MAX_LAYERS:
        raise ValueError(
            f"{len(rows)} layers; an array holds at most {PACK_MAX_LAYERS} layers (wgpu's default)"
        )
    names = [r["name"] for r in rows]

    out = Path(out_dir)
    out.mkdir(parents=True, exist_ok=True)
    packs = []
    if names:
        tools = _tools()
        with tempfile.TemporaryDirectory(dir=out) as tmp:
            for size in sizes:
                # The data maps are made once per size, one RGBA PNG per material, and shared by the formats.
                data_inputs = [data_image(n, size, maps_dir, Path(tmp) / f"{size}-{n}-data.png") for n in names]
                for fmt in formats:
                    for kind in PACK_MAPS:
                        if kind == "data":
                            inputs = data_inputs
                        else:
                            inputs = [Path(maps_dir) / n / str(size) / f"{kind}.png" for n in names]
                        for path in inputs:
                            if not path.is_file():
                                raise ValueError(f"no {path.name} at {size} px for a {fmt} pack: {path}")
                        if kind == "colour":
                            # ctt needs one pixel format for every layer: glass's colour keeps its alpha,
                            # so every colour map goes in as RGBA (opaque ones at alpha 255)
                            inputs = [_rgba_copy(path, Path(tmp) / f"{size}-{i}-colour.png") for i, path in enumerate(inputs)]
                        label = f"{size} px {fmt} {kind}"
                        tmp_path = Path(tmp) / f"{size}-{fmt}-{kind}.ktx2"
                        encode_array(tools, ENCODINGS[fmt][kind], inputs, tmp_path, label)
                        nbytes = tmp_path.stat().st_size
                        if nbytes > PACK_MAX_BYTES:
                            msg = (f"{label} pack is {nbytes} bytes, over {PACK_MAX_BYTES} (25 MiB), "
                                   "the Workers asset limit")
                            if not allow_big:
                                raise ValueError(msg + "; allow_big keeps it")
                            _say(f"warning: {msg}")
                        digest = blake3_hex(tools, tmp_path)
                        os.replace(tmp_path, out / f"{digest}.ktx2")
                        packs.append({"size": size, "format": fmt, "map": kind, "layers": len(names),
                                      "bytes": nbytes, "blake3": digest})
    packs.sort(key=lambda p: (p["size"], p["format"], p["map"]))
    manifest = {"version": PACK_VERSION, "materials": len(names), "packs": packs}
    (out / "packs.json").write_text(json.dumps(manifest, sort_keys=True, indent=2) + "\n", encoding="utf-8")
    return manifest


CREDITS_OUT = FALLBACK_OUT / "CREDITS.md"


def _check_map(problems, fallback_dir, name, kind):
    """Append a problem unless the fallback map <name>.<kind>.png exists and is FALLBACK_PX square."""
    path = Path(fallback_dir) / f"{name}.{kind}.png"
    if not path.is_file():
        problems.append(f"missing {kind} map for {name}")
        return
    try:
        with Image.open(path) as im:
            size = im.size
    except (OSError, Image.DecompressionBombError) as e:
        problems.append(f"{name}: {kind} map is unreadable: {e}")
        return
    if size != (FALLBACK_PX, FALLBACK_PX):
        problems.append(f"{name}: {kind} map is {size[0]} by {size[1]}, not {FALLBACK_PX} by {FALLBACK_PX}")


def check(manifest_path=materials.MANIFEST, originals_dir=ORIGINALS, index_path=INDEX_OUT,
          fallback_dir=FALLBACK_OUT, blocks_path=BLOCKS, notes=None):
    """Check the materials build and return a list of problems (empty when all is well).

    Nothing is downloaded. An original that is not on disk is a note, not a problem, because the
    fetcher can get it, provided its link is on the source's allowed host; a link that is not is a
    problem. A source with no fetcher yet has no host list, so its link only has to be https. Notes
    (things not checked, or not yet downloaded) are appended to `notes` when a list is given. A block's
    material must be a name in the manifest (or in the index, when one exists), so the block check runs
    without an index; the index's rows and fallback maps are checked only when the index exists.
    """
    problems = []
    notes = [] if notes is None else notes
    try:
        manifest = materials.load(Path(manifest_path))
    except (OSError, ValueError) as e:
        return [f"manifest {manifest_path}: {e}"]
    # materials.validate also refuses any licence other than CC0-1.0. Stop here if it fails, since
    # the checks below read the fields it has not confirmed.
    errors = materials.validate(manifest)
    if errors:
        return errors

    for m in manifest["materials"]:
        name = m["name"]
        hosts = fetch_materials.SOURCE_HOSTS.get(m["source"])
        seen = set()
        for f in m["files"]:
            url = f["url"]
            try:
                fname = fetch_materials.file_name(url)
            except ValueError as e:
                problems.append(f"{name}: {e}")
                continue
            # Two files with one name would overwrite each other in originals/<name>/.
            if fname in seen:
                problems.append(f"{name}: two files are named {fname}")
            seen.add(fname)
            if hosts is None:
                # No fetcher for this source yet, so its host is not known; the link must still be https.
                if not _is_https(url):
                    problems.append(f"{name}: {url!r} is not an https link")
                notes.append(f"{name}: no fetcher for source {m['source']} yet; its host is not checked")
            elif not fetch_materials.host_allowed(url, hosts):
                problems.append(f"{name}: {url!r} is not an https link on {', '.join(hosts)}")
            path = Path(originals_dir) / name / fname
            if not path.is_file():
                notes.append(f"{name}: {fname} not downloaded")
                continue
            try:
                same = fetch_materials.check_md5(path, f["md5"])
            except OSError as e:
                problems.append(f"{name}: cannot read {path}: {e}")
                continue
            if not same:
                problems.append(f"{name}: {path} md5 is not {f['md5']}")

    # The block check needs only the names, so it runs without an index. An index that exists adds
    # its rows' names too: the engine reads the index, so a name in it is one the engine accepts.
    names = {m["name"] for m in manifest["materials"]}
    index_file = Path(index_path)
    rows = []
    if not index_file.is_file():
        notes.append(f"no index at {index_file}; its rows and the fallback maps are not checked")
    else:
        try:
            rows = json.loads(index_file.read_text(encoding="utf-8"))["materials"]
            if not isinstance(rows, list):
                raise ValueError("materials is not a list")
        except (OSError, ValueError, KeyError, TypeError) as e:
            problems.append(f"index {index_file}: {e}")
            rows = []

    for row in rows:
        if not isinstance(row, dict) or not isinstance(row.get("name"), str):
            problems.append("index: a row has no name")
            continue
        name = row["name"]
        if not materials.NAME_RE.fullmatch(name):
            problems.append(f"index: name {name!r} is not a valid material name")
            continue
        names.add(name)
        if "of" in row:
            # A variant has no maps of its own; its base's are checked on the base's row.
            continue
        for kind in FALLBACK_KINDS:
            _check_map(problems, fallback_dir, name, kind)
        glow = row.get("glow")
        if not _finite(glow):
            problems.append(f"{name}: glow in the index is not a finite number")
        elif glow > 0:
            _check_map(problems, fallback_dir, name, FALLBACK_OPTIONAL)

    blocks_file = Path(blocks_path)
    try:
        blocks = json.loads(blocks_file.read_text(encoding="utf-8"))
        blocks = blocks.get("blocks", []) if isinstance(blocks, dict) else None
        if not isinstance(blocks, list):
            raise ValueError("no blocks list")
    except (OSError, ValueError) as e:
        problems.append(f"blocks {blocks_file}: {e}")
        return problems
    for block in blocks:
        if not isinstance(block, dict) or "material" not in block:
            continue
        material = block["material"]
        if not (isinstance(material, str) and material in names):
            problems.append(f"block {block.get('name')!r} names unknown material {material!r}")
        # A block that has a material draws its faces from materials too, so a face name that is not
        # one would fall back to a missing texture. Blocks with no `material` keep legacy tile names.
        # glass, liquid and flame blocks are drawn through the standard-material path, which still
        # reads atlas tiles: their faces keep the legacy tile names and only `material` names the
        # material (far colours, the index)
        if block.get("glass") or block.get("liquid") or block.get("flame"):
            continue
        for face in FACE_FIELDS:
            if face in block and not (isinstance(block[face], str) and block[face] in names):
                problems.append(f"block {block.get('name')!r} {face} names unknown material {block[face]!r}")
    return problems


def _is_https(url):
    """True for an https URL that names a host. Anything that is not a string, or will not parse, is not."""
    if not isinstance(url, str):
        return False
    try:
        parts = urlsplit(url)
    except ValueError:
        return False
    return parts.scheme == "https" and bool(parts.netloc)


def _cell(text):
    """Text for one markdown table cell. A row is one line, so whitespace (a tab, a CR or an LF) becomes a
    space. Each character that could end the cell or start markup gets a backslash. The backslash goes
    first, so the escapes added after it are not escaped again."""
    s = " ".join(str(text).split())
    for ch in ("\\", "|", "<", ">", "`", "[", "]"):
        s = s.replace(ch, "\\" + ch)
    return s


# What a link destination may keep unencoded. Everything else (a space, a parenthesis, a pipe, a
# bracket, a backslash) is percent-encoded, so it cannot end the link or the table cell early.
URL_SAFE = "%:/?#&=+,;@!*'~"


def _link_cell(text):
    """A table cell for a URL: a link when the URL is https, plain escaped text otherwise. Only https is
    linked, so a licence_url cannot make a clickable link to anything but a secure host."""
    s = " ".join(str(text).split())
    if not _is_https(s):
        return _cell(s)
    return f"[{_cell(s)}]({quote(s, safe=URL_SAFE)})"


def credits(manifest_path=materials.MANIFEST, out_path=CREDITS_OUT):
    """Write the credits file and return its text: a heading, the licence line, and one table row per
    material in name order. Nothing in it depends on the clock or the machine, so the same manifest
    always gives the same bytes. Refuses a manifest that does not validate."""
    manifest = materials.load(Path(manifest_path))
    errors = materials.validate(manifest)
    if errors:
        raise ValueError("invalid materials manifest: " + "; ".join(errors))

    lines = [
        "# Block material credits",
        "",
        "All the block materials here are CC0 1.0 (no rights reserved). Each row names where its files came from.",
        "",
        "| name | source | asset id | licence | link |",
        "| --- | --- | --- | --- | --- |",
    ]
    for m in sorted(manifest["materials"], key=lambda e: e["name"]):
        asset = "made by tools/assets/build_materials.py from noise" if m["source"] == "own" else m["asset_id"]
        cells = [_cell(m["name"]), _cell(m["source"]), _cell(asset), _cell(m["licence"]), _link_cell(m["licence_url"])]
        lines.append("| " + " | ".join(cells) + " |")
    text = "\n".join(lines) + "\n"
    out = Path(out_path)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(text.encode("utf-8"))
    return text


# ---------------------------------------------------------------- fixture (P1.9)

# The engine's test set: three materials made from our own noise, run through the same steps as the
# real ones, so the engine's tests read what this tool builds and not data/materials.json (which
# changes with every material added). fix_wood is noise too (seed 2), not a wood photo.
FIXTURE_OUT = ROOT / "crates" / "vox-world" / "testdata" / "materials"
FIXTURE_MATERIALS = (("fix_stone", 1), ("fix_wood", 2), ("fix_glow", 3))
FIXTURE_KIND = "stone_noise"
FIXTURE_GLOW = "fix_glow"
# One block per fixture material, each with values away from the defaults, so every column of the
# index is tested with a value that a swapped or misread column would get wrong.
FIXTURE_BLOCKS = (
    {"name": "fix_stone", "material": "fix_stone", "bump": 2.0, "relief": 0.7, "soak": 0.3},
    {"name": "fix_wood", "material": "fix_wood", "tint": [0.8, 0.6, 0.4], "relief": 0.5, "metallic": 0.1},
    {"name": "fix_glow", "material": "fix_glow", "glow": 2.0},
)
# own_maps makes no glow map, so fix_glow's glow is its height map's top: lit (FIXTURE_GLOW_RGB) where
# the height is at least this (0 to 1), black elsewhere.
FIXTURE_GLOW_THRESHOLD = 0.75
FIXTURE_GLOW_RGB = (255, 160, 60)
# Variants: (name, base, tint). A variant shares its base's layer; the engine's tests read its row
# (its layer is fix_stone's, its tint is this one).
FIXTURE_VARIANTS = (("fix_stone_red", "fix_stone", [1.0, 0.4, 0.4]),)
FIXTURE_SIZES = (FALLBACK_PX,)
FIXTURE_FORMATS = ("raw",)
# The manifest's retrieved field is required by the validator; no fixture output contains it.
FIXTURE_DATE = "2026-12-01"


def _fixture_manifest():
    """The fixture's manifest: three own materials and the variants, built in memory (data/materials is
    not touched)."""
    own = [
        {
            "name": name,
            "source": "own",
            "asset_id": "own",
            "licence": materials.LICENCE,
            "licence_url": "https://vox.fail",
            "retrieved": FIXTURE_DATE,
            "files": [],
            "normal_convention": "gl",
            "tileable": True,
            "overlay": None,
            "notes": f"fixture: {FIXTURE_KIND} noise, seed {seed}",
        }
        for name, seed in FIXTURE_MATERIALS
    ]
    variants = [
        {
            "name": name,
            "source": "variant",
            "of": base,
            "tint": list(tint),
            "asset_id": base,
            "licence": materials.LICENCE,
            "licence_url": "https://vox.fail",
            "retrieved": FIXTURE_DATE,
            "files": [],
            "normal_convention": "gl",
            "tileable": True,
            "overlay": None,
            "notes": f"fixture: {base} with tint {tint}",
        }
        for name, base, tint in FIXTURE_VARIANTS
    ]
    return {"version": 1, "materials": own + variants}


def _fixture_glow(maps_dir, name):
    """Write a 128 px glow map for one material from its height map. Returns the path written."""
    folder = Path(maps_dir) / name / str(FALLBACK_PX)
    with Image.open(folder / "height.png") as im:
        h = np.asarray(im.convert("L"), dtype=np.float32) / 255
    lit = (h >= FIXTURE_GLOW_THRESHOLD).astype(np.float32)[..., None]
    rgb = np.round(lit * np.array(FIXTURE_GLOW_RGB, dtype=np.float32)).astype(np.uint8)
    return _write(folder, "glow.png", rgb)


def _fixture_maps(maps_dir):
    """Make the three fixture materials' maps into maps_dir: their own noise, and fix_glow's glow map."""
    for name, seed in FIXTURE_MATERIALS:
        own_maps(name, seed, FIXTURE_KIND, maps_dir, sizes=FIXTURE_SIZES)
    _fixture_glow(maps_dir, FIXTURE_GLOW)


def fixture(out_dir=FIXTURE_OUT):
    """Build the engine's test set into out_dir: each material's 128 px PNGs (<name>.<map>.png), the
    index materials.json (three materials and their variants as rows; fix_glow glows), and the raw 128
    packs with packs.json in
    out_dir/packs. The maps are made in a temporary folder. Every step is deterministic, so two runs
    give the same bytes. Returns the files under out_dir, relative and sorted."""
    out = Path(out_dir)
    manifest = _fixture_manifest()
    blocks = {"blocks": [dict(b) for b in FIXTURE_BLOCKS]}
    with tempfile.TemporaryDirectory() as tmp:
        maps_dir = Path(tmp) / "maps"
        _fixture_maps(maps_dir)
        for name, _ in FIXTURE_MATERIALS:
            fallback(name, maps_dir, out)
        index_path = out / "materials.json"
        index(manifest, blocks, maps_dir, index_path)
        # Packs are named by hash, so an old pack would stay beside a new one; the folder is rebuilt.
        shutil.rmtree(out / "packs", ignore_errors=True)
        pack(index_path, maps_dir, out / "packs", sizes=FIXTURE_SIZES, formats=FIXTURE_FORMATS)
    return sorted(str(p.relative_to(out)) for p in out.rglob("*") if p.is_file())


def _manifest_glow_mask(name):
    """The glow_mask the manifest gives a material, or None when it has none or is not listed."""
    manifest = materials.load()
    errors = materials.validate(manifest)
    if errors:
        raise ValueError("invalid materials manifest: " + "; ".join(errors))
    for entry in manifest["materials"]:
        if entry["name"] == name:
            return entry.get("glow_mask")
    return None


def _manifest_roughness_mean(name):
    """The roughness_mean the manifest gives a material, or None when it has none or is not listed."""
    manifest = materials.load()
    errors = materials.validate(manifest)
    if errors:
        raise ValueError("invalid materials manifest: " + "; ".join(errors))
    for entry in manifest["materials"]:
        if entry["name"] == name:
            return entry.get("roughness_mean")
    return None


def _manifest_ore(name):
    """The (of, mineral) the manifest gives an own ore. ValueError if the name is not listed or has no
    `of` and `mineral` (the own ore's two fields)."""
    manifest = materials.load()
    errors = materials.validate(manifest)
    if errors:
        raise ValueError("invalid materials manifest: " + "; ".join(errors))
    for entry in manifest["materials"]:
        if entry["name"] == name:
            if "of" not in entry or "mineral" not in entry:
                raise ValueError(f"{name}: an ore needs 'of' and 'mineral' in the manifest")
            return entry["of"], entry["mineral"]
    raise ValueError(f"{name} is not in the manifest")


def main(argv=None):
    parser = argparse.ArgumentParser(description="Make block material maps (see the module docstring).")
    sub = parser.add_subparsers(dest="cmd", required=True)

    m = sub.add_parser("maps", help="maps from an original")
    m.add_argument("--name", required=True)
    m.add_argument("--originals", type=Path, default=ORIGINALS)
    m.add_argument("--out", type=Path, default=MAPS)
    m.add_argument("--glow-mask", choices=materials.GLOW_MASKS, default=None,
                   help="glow map when there is no emission map; default: the manifest's glow_mask")
    m.add_argument("--roughness-mean", type=float, default=None,
                   help="scale the roughness map to this mean (above 0, at most 1); default: the manifest's roughness_mean")

    o = sub.add_parser("own", help="maps made from our own noise")
    o.add_argument("--name", required=True)
    o.add_argument("--seed", type=int, required=True)
    o.add_argument("--kind", choices=OWN_KINDS, required=True)
    o.add_argument("--out", type=Path, default=MAPS)

    f = sub.add_parser("fallback", help="copy a material's 128 px maps to the engine's fallback folder")
    f.add_argument("--name", required=True)
    f.add_argument("--maps", type=Path, default=MAPS)
    f.add_argument("--out", type=Path, default=FALLBACK_OUT)

    i = sub.add_parser("index", help="write data/materials.json from the manifest and blocks.json")
    i.add_argument("--manifest", type=Path, default=materials.MANIFEST)
    i.add_argument("--blocks", type=Path, default=BLOCKS)
    i.add_argument("--maps", type=Path, default=MAPS)
    i.add_argument("--out", type=Path, default=INDEX_OUT)

    k = sub.add_parser("pack", help="KTX2 array packs per size and format, named by BLAKE3 hash")
    k.add_argument("--index", type=Path, default=INDEX_OUT)
    k.add_argument("--maps", type=Path, default=MAPS)
    k.add_argument("--out", type=Path, default=PACKS_OUT)
    k.add_argument("--sizes", type=lambda s: tuple(int(x) for x in s.split(",")), default=PACK_SIZES)
    k.add_argument("--formats", type=lambda s: tuple(s.split(",")), default=PACK_FORMATS)
    k.add_argument("--allow-big", action="store_true", help="warn, not fail, on a pack over 25 MiB")

    c = sub.add_parser("check", help="check the manifest, originals, fallback maps and block material names")
    c.add_argument("--manifest", type=Path, default=materials.MANIFEST)
    c.add_argument("--originals", type=Path, default=ORIGINALS)
    c.add_argument("--index", type=Path, default=INDEX_OUT)
    c.add_argument("--fallback", type=Path, default=FALLBACK_OUT)
    c.add_argument("--blocks", type=Path, default=BLOCKS)

    r = sub.add_parser("credits", help="write the materials' credits file")
    r.add_argument("--manifest", type=Path, default=materials.MANIFEST)
    r.add_argument("--out", type=Path, default=CREDITS_OUT)

    x = sub.add_parser("fixture", help="build the engine's test set of three materials into testdata")
    x.add_argument("--out", type=Path, default=FIXTURE_OUT)

    args = parser.parse_args(argv)
    try:
        if args.cmd == "maps":
            glow_mask = args.glow_mask if args.glow_mask is not None else _manifest_glow_mask(args.name)
            roughness_mean = (args.roughness_mean if args.roughness_mean is not None
                              else _manifest_roughness_mean(args.name))
            report = maps(args.name, args.originals, args.out, glow_mask=glow_mask, roughness_mean=roughness_mean)
            print(f"{args.name}: {len(report['written'])} files, edge difference {report['edge_diff']:.3f}")
        elif args.cmd == "own":
            of, mineral = _manifest_ore(args.name) if args.kind == ORE_KIND else (None, None)
            report = own_maps(args.name, args.seed, args.kind, args.out, of=of, mineral=mineral)
            print(f"{args.name}: {len(report['written'])} files ({args.kind}, seed {args.seed})")
        elif args.cmd == "fallback":
            written = fallback(args.name, args.maps, args.out)
            print(f"{args.name}: {len(written)} files in {args.out}")
        elif args.cmd == "pack":
            manifest = pack(args.index, args.maps, args.out, args.sizes, args.formats, args.allow_big)
            print(f"{args.out}: {len(manifest['packs'])} packs for {manifest['materials']} layers")
        elif args.cmd == "check":
            notes = []
            problems = check(args.manifest, args.originals, args.index, args.fallback, args.blocks, notes)
            for n in notes:
                print(f"note: {n}")
            for p in problems:
                _say(f"problem: {p}")
            if problems:
                _say(f"{len(problems)} problem(s)")
                return 1
            print("OK")
            return 0
        elif args.cmd == "credits":
            credits(args.manifest, args.out)
            print(f"{args.out}: written")
        elif args.cmd == "fixture":
            written = fixture(args.out)
            print(f"{args.out}: {len(written)} files")
        else:
            table = index(args.manifest, args.blocks, args.maps, args.out)
            print(f"{args.out}: {len(table['materials'])} materials")
    except (ValueError, OSError, zipfile.BadZipFile, Image.DecompressionBombError) as e:
        _say(f"error: {e}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
