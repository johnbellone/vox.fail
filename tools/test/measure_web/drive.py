#!/usr/bin/env python3
"""Drives measure_web/index.html in Chrome for each world and writes the numbers as JSON.

    python3 tools/test/measure_web/drive.py OUT_DIR --base http://127.0.0.1:8930 \
        --world sea=ws://127.0.0.1:7791/ws --world yard=ws://127.0.0.1:7792/ws \
        [--detail browser] [--seconds 20] [--warmup 5]

For each world and each --detail, a fresh page (a fresh client) opens the page, waits for
window.stats().readyMs, waits --warmup seconds, starts a window (resetFrames), waits --seconds,
then reads stats() and takes a screenshot. The socket's bytes are counted here as well (playwright's
websocket framereceived events), as a cross check on the page's own count.

Runs headed: Chrome draws WebGPU canvases only with a display (DISPLAY, or Xvfb). Needs playwright
(pip install playwright) and Google Chrome at CHROME below. Writes OUT_DIR/measure.json, one
screenshot per run, and prints a table. Exits non-zero if any run failed.
"""
import argparse
import asyncio
import json
import os
import platform
import subprocess
import sys
import time
from pathlib import Path
from urllib.parse import quote

from playwright.async_api import async_playwright

CHROME = os.environ.get("CHROME", "/usr/bin/google-chrome-stable")
# WebGPU on the desktop GPU: the flags that expose it on Linux with a Radeon (see README.md)
FLAGS = ["--enable-unsafe-webgpu", "--enable-features=Vulkan,UseSkiaRenderer", "--use-angle=vulkan",
         "--ignore-gpu-blocklist"]


def machine() -> dict:
    """What this run ran on, from the OS: CPU model and the GPU's PCI name, when they can be read."""
    info = {"platform": platform.platform(), "cpus": os.cpu_count()}
    try:
        with open("/proc/cpuinfo", encoding="utf-8") as f:
            info["cpu"] = next((line.split(":", 1)[1].strip() for line in f if line.startswith("model name")), "")
    except OSError:
        pass
    try:
        out = subprocess.run(["lspci"], capture_output=True, text=True, timeout=10).stdout
        info["gpu"] = next((line.split(": ", 1)[1] for line in out.splitlines() if "VGA" in line or "Display" in line), "")
    except (OSError, subprocess.SubprocessError):
        pass
    return info


async def run_one(browser, base: str, name: str, world: str, detail: str, warmup: float, seconds: float, out: Path) -> dict:
    # the machine's load when the run starts: other work on the same CPUs changes the frame times
    result = {"world": name, "url": world, "detail": detail, "loadavg_1m_at_start": round(os.getloadavg()[0], 2)}
    counts = {"bytes": 0, "frames": 0}
    context = await browser.new_context(viewport={"width": 1280, "height": 720})
    page = await context.new_page()

    def on_socket(ws):
        ws.on("framereceived", lambda payload: (counts.__setitem__("frames", counts["frames"] + 1),
                                                counts.__setitem__("bytes", counts["bytes"] + len(payload))))

    page.on("websocket", on_socket)
    try:
        started = time.monotonic()
        await page.goto(f"{base}/index.html?world={quote(world, safe='')}&detail={detail}")
        await page.wait_for_function("() => window.stats && window.stats().readyMs !== null",
                                     timeout=300_000, polling=500)
        result["ready_wall_s"] = round(time.monotonic() - started, 2)
        await asyncio.sleep(warmup)
        await page.evaluate("resetFrames()")
        mark = dict(counts)
        t_reset = time.monotonic()
        await asyncio.sleep(seconds)
        stats = await page.evaluate("stats()")
        window_s = time.monotonic() - t_reset
        result["stats"] = stats
        result["py_window_s"] = round(window_s, 2)
        result["py_ws_bytes"] = counts["bytes"] - mark["bytes"]
        result["py_ws_frames"] = counts["frames"] - mark["frames"]
        result["py_ws_KBps"] = round(result["py_ws_bytes"] / 1024 / window_s, 1)
        result["py_ws_bytes_since_open"] = counts["bytes"]
        shot = out / f"{name}-{detail}.png"
        await page.screenshot(path=str(shot))
        result["screenshot"] = shot.name
        result["ok"] = not stats.get("errors")
    except Exception as e:  # one world failing should not stop the others
        result["ok"] = False
        result["error"] = f"{type(e).__name__}: {e}"
        try:
            result["stats"] = await page.evaluate("stats()")
        except Exception:
            pass
        try:
            await page.screenshot(path=str(out / f"{name}-{detail}-failed.png"))
        except Exception:
            pass
    finally:
        await context.close()
    return result


async def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("out", type=Path)
    ap.add_argument("--base", default="http://127.0.0.1:8930", help="where the static server serves measure/, pkg/, data/, assets/")
    ap.add_argument("--world", action="append", required=True, help="NAME=ws://host:port/ws (repeatable)")
    ap.add_argument("--detail", action="append", help="browser, desktop or mobile (repeatable; default browser)")
    ap.add_argument("--seconds", type=float, default=20.0)
    ap.add_argument("--warmup", type=float, default=5.0)
    args = ap.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    worlds = [w.split("=", 1) for w in args.world]
    details = args.detail or ["browser"]

    results = []
    async with async_playwright() as p:
        browser = await p.chromium.launch(executable_path=CHROME, args=FLAGS, headless=False)
        version = browser.version
        for detail in details:
            for name, url in worlds:
                print(f"{name} ({detail}) ...", flush=True)
                r = await run_one(browser, args.base, name, url, detail, args.warmup, args.seconds, args.out)
                results.append(r)
                s = r.get("stats", {})
                print(f"  ok={r.get('ok')} ready={s.get('readyMs')}ms fps={s.get('fps')} "
                      f"p50={s.get('frameMs', {}).get('p50')} p95={s.get('frameMs', {}).get('p95')} "
                      f"wasm={s.get('wasmMemoryMB')}MB ws={r.get('py_ws_KBps')}KB/s"
                      + (f" error={r['error']}" if r.get("error") else ""), flush=True)
        await browser.close()

    adapter = next((r["stats"]["adapter"] for r in results if r.get("stats", {}).get("adapter")), None)
    doc = {"chrome": version, "chrome_path": CHROME, "flags": FLAGS, "adapter": adapter,
           "machine": machine(), "seconds": args.seconds, "warmup": args.warmup, "runs": results}
    (args.out / "measure.json").write_text(json.dumps(doc, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {args.out / 'measure.json'}")
    return 0 if all(r.get("ok") for r in results) else 1


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
