#!/usr/bin/env python3
"""End to end in a browser: the world editor places a portal, and a second page sees it.

Drives the React site (apps/site) with Chrome. Needs a directory on :7700 that lists the yard and
the void, a yard world and a void world started with the directory's key (so /edit can sign in and
the editor is the world's own), and the site built into apps/site/dist with the browser client in
apps/site/public/pkg (tools/dev/build_web.sh). It cannot run against tools/dev/play-local.sh, whose
guest worlds have no sign-in: /edit sends guests to the start page.

    python3 tools/test/editor_e2e.py OUT_DIR [--base http://127.0.0.1:7700]
        [--directory-bin PATH --directory-db PATH]

The flow: sign up an account and make a character; open /edit?world=yard; seed a plot around the yard's
spawn in the directory's database (a Basic builder may only build in a plot; the claim form itself is
not exercised, see seed_plot); with --directory-bin and --directory-db, grant the account authority so
it can pay for a portal. Then open /edit?world=yard,
hold the Portal tool, mark a spot on the canvas and create a portal toward the void (the form's
"Leads to": a world). Its row appears in the entity list. A second browser context signs up another
account and sees that row on its own /edit?world=yard page. Then the first account marks a spot
outside the plot (and sets its x far off), and the refusal's reason shows in the form.

Writes a screenshot of each step and console.log to OUT_DIR. Exits non-zero if a step fails, and
then writes failed.png. Without --directory-bin, the account has only its starting authority, so
the portal step fails with the directory's "not enough authority" answer; that is reported as the
failing step.
With no arguments it prints this usage and exits 0; playwright is imported only for a run.
"""
import asyncio
import os
import random
import re
import subprocess
import sys
import time
from pathlib import Path

# Real WebGPU on the machine's GPU by default (Chrome); set VOX_E2E_SWIFTSHADER=1 for the software
# renderer CI-style machines use. VOX_E2E_CHROME names a Chrome/Chromium binary to use instead of
# playwright's own.
if os.environ.get("VOX_E2E_SWIFTSHADER"):
    GPU = ["--enable-unsafe-webgpu", "--enable-features=Vulkan", "--use-vulkan=swiftshader",
           "--use-webgpu-adapter=swiftshader", "--use-angle=swiftshader", "--ignore-gpu-blocklist"]
else:
    GPU = ["--enable-unsafe-webgpu", "--enable-features=Vulkan,UseSkiaRenderer", "--use-angle=vulkan",
           "--ignore-gpu-blocklist"]
CHROME = os.environ.get("VOX_E2E_CHROME") or None
DEFAULT_BASE = "http://127.0.0.1:7700"
EDIT = "/edit?world=yard"
PORTAL_NAME_MAX = 32
# the directory's answer for a plot claim needs the account to have been seen in the world: the
# world reports its players once a minute (the directory's report_every), so the wait is a bit over
REPORT_WAIT_MS = 75000
GRANT = 50


def usage() -> None:
    print(__doc__.strip())


async def sign_up(pg, base: str, name: str) -> None:
    """Makes an account and a character (the start page's form, then /create), and ends on the start page."""
    await pg.goto(base + "/")
    await pg.get_by_text("New account", exact=True).click()
    # Mantine adds a required mark (" *") to these labels, so the match is a prefix, not exact
    await pg.get_by_label(re.compile(r"^Name\b")).fill(name)
    await pg.get_by_label(re.compile(r"^Password\b")).fill("a long password")
    await pg.get_by_role("button", name="Make my account", exact=True).click()
    await pg.wait_for_url("**/create", timeout=10000)
    await pg.get_by_role("button", name=re.compile("^Officer")).wait_for(timeout=30000)
    await pg.wait_for_timeout(2000)
    await pg.get_by_role("button", name=re.compile("^Officer")).click()
    await pg.get_by_role("group", name="On your head").get_by_text("crown", exact=True).click()
    await pg.wait_for_timeout(2000)
    await pg.get_by_role("button", name="Save character", exact=True).click()
    await pg.wait_for_url(base + "/", timeout=10000)
    await pg.get_by_role("link", name="Open the level editor").wait_for(state="visible", timeout=10000)


async def open_editor(pg, base: str) -> None:
    """Opens /edit and waits until the client says it is in: the page's loading text goes away."""
    await pg.goto(base + EDIT)
    # the Center that says "Opening ..." or "Loading ..." is drawn only until the client is ready
    await pg.locator("text=/^(Opening|Loading)/").first.wait_for(state="hidden", timeout=240000)
    # "Connected" is shown before the client says `ready`; the page resets the tool to Select when
    # it does, so wait for what only a ready world has: the entity list's Spawn and Settings rows
    await pg.get_by_role("button", name="Settings", exact=True).wait_for(state="visible", timeout=120000)
    await pg.wait_for_timeout(2000)


async def fly_to_portal(pg) -> None:
    """Clicks the first portal row in the entity list: the editor flies the player there, away from
    where people arrive, so a plot claimed where the player then stands is clear of the spawn."""
    row = pg.get_by_role("button", name=re.compile('^Portal "'))
    await row.first.wait_for(state="visible", timeout=30000)
    await row.first.click()
    await pg.wait_for_timeout(3000)


async def claim_plot(pg, base: str, out: Path) -> None:
    """Claims a plot in the yard on /inventory, where the account stood last. The world reports the
    account's place once a minute, so this waits for the report: the page's Where list is empty
    until then, and the page is reloaded until it has the yard."""
    await pg.wait_for_timeout(REPORT_WAIT_MS)
    deadline = time.monotonic() + 240
    while True:
        await pg.goto(base + "/inventory")
        await pg.wait_for_timeout(2000)
        where = pg.get_by_role("combobox", name="Where")
        if await where.count() and (await where.input_value()).strip():
            break
        if time.monotonic() > deadline:
            raise AssertionError("the yard never reported the account's place: no plot can be claimed")
        await pg.wait_for_timeout(5000)
    await pg.get_by_role("button", name="Claim a plot", exact=True).click()
    await pg.get_by_text(re.compile("^Claimed:")).wait_for(state="visible", timeout=30000)
    await pg.screenshot(path=str(out / "0_plot.png"))


RULES_WAIT_MS = 45000


def seed_plot(db: str, name: str) -> None:
    """Gives the account a plot around the yard's spawn by writing the directory's table directly.

    A test shortcut: claiming a plot on /inventory needs the account to have been reported in the
    yard (once a minute) and refuses a spot near where people arrive, so this script does not
    exercise the claim form. The plot is 64 x 64 blocks around (0, 0)."""
    import sqlite3
    c = sqlite3.connect(db, timeout=30)
    row = c.execute("SELECT id FROM accounts WHERE name = ?", (name,)).fetchone()
    if row is None:
        raise AssertionError(f"no account called {name}")
    c.execute("INSERT INTO plots (world, owner, x0, z0, x1, z1, grp, created) VALUES ('yard', ?, -32, -32, 32, 32, NULL, ?)",
              (row[0], int(time.time())))
    c.commit()
    c.close()
    print(f"plot: {name} owns the yard from -32,-32 to 32,32")


def grant_authority(directory_bin: str, db: str, name: str) -> None:
    """Gives the account GRANT authority with the directory's operator command (`admin grant`)."""
    done = subprocess.run([directory_bin, "--db", db, "admin", "grant", name, str(GRANT)],
                          capture_output=True, text=True, timeout=60)
    print("grant:", (done.stdout + done.stderr).strip())
    if done.returncode != 0:
        raise AssertionError(f"the operator grant failed: exit {done.returncode}")


async def choose_void(pg, dialog) -> None:
    """Sets the new portal's destination to the void: Leads to a world, then the void in World."""
    await dialog.get_by_label(re.compile(r"^Leads to\b")).click()
    await pg.get_by_role("option", name="a world", exact=True).click()
    await dialog.get_by_label(re.compile(r"^World\b")).click()
    await pg.get_by_role("option", name=re.compile("void", re.IGNORECASE)).first.click()


async def mark_spot(pg, dx: float = 0, dy: float = 0, out: Path | None = None) -> None:
    """Holds the Portal tool and clicks the canvas where the ghost shows (the canvas centre,
    offset by dx, dy pixels)."""
    await pg.get_by_role("button", name="Portal", exact=True).click()
    box = await pg.locator("#editor-game").bounding_box()
    x = box["x"] + box["width"] / 2 + dx
    y = box["y"] + box["height"] / 2 + dy
    await pg.mouse.move(x, y)
    await pg.wait_for_timeout(1500)
    if out is not None:
        await pg.screenshot(path=str(out / "hover.png"))
    # the first click on the canvas only captures the pointer (the client's rule: that click does
    # nothing else); the second is the click that marks the spot
    await pg.mouse.click(x, y)
    await pg.wait_for_timeout(800)
    await pg.mouse.click(x, y)


async def run(out: Path, base: str, directory_bin: str | None, directory_db: str | None) -> None:
    from playwright.async_api import async_playwright

    out.mkdir(parents=True, exist_ok=True)
    suffix = random.randint(100, 999)
    portal = f"E2E {suffix}"
    far = f"E2E far {suffix}"
    assert len(portal) <= PORTAL_NAME_MAX and len(far) <= PORTAL_NAME_MAX
    logs: list[str] = []

    async with async_playwright() as p:
        # headed, as in web_e2e.py: headless Chromium does not put WebGPU canvases in screenshots
        b = await p.chromium.launch(args=GPU, headless=False, executable_path=CHROME)
        ctx1 = await b.new_context(viewport={"width": 1280, "height": 800})
        ctx2 = await b.new_context(viewport={"width": 1280, "height": 800})
        pg = await ctx1.new_page()
        other = await ctx2.new_page()
        for name, page in (("a", pg), ("b", other)):
            page.on("console", lambda m, n=name: logs.append(f"[{n}] {m.type}: {m.text}"))
            page.on("pageerror", lambda e, n=name: logs.append(f"[{n}] pageerror: {e}"))
        step = "start"
        try:
            # 1. the editor opens for an account that may edit the yard
            step = "1 sign up and make a character"
            account = f"Editor {suffix}"
            await sign_up(pg, base, account)
            await pg.screenshot(path=str(out / "0_home.png"))
            if directory_bin and directory_db:
                grant_authority(directory_bin, directory_db, account)
            step = "1 seed a plot around the yard's spawn (test shortcut)"
            if directory_db:
                seed_plot(directory_db, account)
                # the yard fetches the directory's rules every 30 s
                await pg.wait_for_timeout(RULES_WAIT_MS)
            step = "1 open the editor"
            await open_editor(pg, base)
            await pg.screenshot(path=str(out / "1_editor.png"))

            # 2. the Portal tool marks a spot; the New portal form opens
            step = "2 mark a spot with the Portal tool"
            await mark_spot(pg, out=out)
            dialog = pg.get_by_role("dialog", name="New portal")
            await dialog.wait_for(state="visible", timeout=15000)
            await dialog.get_by_label(re.compile(r"^Name\b")).fill(portal)
            await pg.screenshot(path=str(out / "2_spot.png"))

            # 3. its destination: the void; then Create portal
            step = "3 create the portal toward the void"
            await choose_void(pg, dialog)
            await dialog.get_by_role("button", name="Create portal").click()

            # 4. the edit is done when the form closes, and the portal's row is in the list
            step = "4 the portal's row is in the entity list"
            await dialog.wait_for(state="detached", timeout=15000)
            row = pg.get_by_role("button", name=f'Portal "{portal}"')
            await row.wait_for(state="visible", timeout=15000)
            await pg.screenshot(path=str(out / "3_placed.png"))

            # 5. a second account, on its own page, sees the portal
            step = "5 a second account sees the portal"
            await sign_up(other, base, f"Visitor {suffix}")
            await open_editor(other, base)
            await other.get_by_role("button", name=f'Portal "{portal}"').wait_for(state="visible", timeout=30000)
            await other.screenshot(path=str(out / "4_second_page.png"))

            # 6. a refusal: a portal outside the plot is refused, and the reason shows in the form
            step = "6 a spot outside the plot is refused with a reason"
            await mark_spot(pg, dx=60, dy=60)
            dialog = pg.get_by_role("dialog", name="New portal")
            await dialog.wait_for(state="visible", timeout=15000)
            await dialog.get_by_label(re.compile(r"^Name\b")).fill(far)
            await dialog.get_by_label("Position x").fill("100000")
            await choose_void(pg, dialog)
            await dialog.get_by_role("button", name="Create portal").click()
            reason = dialog.get_by_role("alert")
            await reason.wait_for(state="visible", timeout=15000)
            text = (await reason.inner_text()).strip()
            if not text:
                raise AssertionError("the refusal shows no reason")
            print("refusal:", text)
            await pg.screenshot(path=str(out / "5_refused.png"))
            print("ok")
        except Exception as e:  # noqa: BLE001 - every failure is a failed run
            await pg.screenshot(path=str(out / "failed.png"))
            print(f"FAILED at step {step}:", e)
            (out / "console.log").write_text("\n".join(logs))
            await b.close()
            sys.exit(1)
        (out / "console.log").write_text("\n".join(logs))
        await b.close()


def main() -> None:
    args = sys.argv[1:]
    if not args or args[0] in ("-h", "--help"):
        usage()
        return

    def option(name: str) -> str | None:
        if name not in args:
            return None
        i = args.index(name)
        value = args[i + 1]
        del args[i:i + 2]
        return value

    base = option("--base") or DEFAULT_BASE
    directory_bin = option("--directory-bin")
    directory_db = option("--directory-db")
    asyncio.run(run(Path(args[0]), base, directory_bin, directory_db))


if __name__ == "__main__":
    main()
