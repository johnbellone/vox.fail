import { describe, expect, test } from "bun:test";
import {
  accountName,
  accountView,
  describeExit,
  describeUpdate,
  percent,
  playButton,
  type VersionsState,
} from "./api";

describe("describeUpdate", () => {
  test("says the launcher is current when there is no update", () => {
    expect(describeUpdate(null)).toBe("The launcher is up to date.");
  });

  test("names the version on offer", () => {
    expect(describeUpdate({ version: "0.2.0", notes: null })).toBe("Launcher 0.2.0 is available.");
  });

  test("does not depend on the release notes", () => {
    expect(describeUpdate({ version: "0.2.0", notes: "fixes" })).toBe("Launcher 0.2.0 is available.");
  });
});

const offer = (over: Partial<VersionsState> = {}): VersionsState => ({
  channel: "stable",
  version: { id: "v0.3.0", protocol: 14 },
  installed: [],
  current_installed: false,
  server_protocol: 14,
  compatible: true,
  error: null,
  ...over,
});

describe("playButton", () => {
  test("waits for the first answer", () => {
    expect(playButton(null, false)).toEqual({ label: "Checking", action: "none", note: null });
  });

  test("offers Install when nothing is installed", () => {
    expect(playButton(offer(), false)).toEqual({ label: "Install", action: "install", note: null });
  });

  test("offers Update when only an older version is installed", () => {
    const state = offer({ installed: ["v0.2.0"] });
    expect(playButton(state, false)).toEqual({ label: "Update", action: "install", note: null });
  });

  test("offers Play when the channel's version is installed", () => {
    const state = offer({ installed: ["v0.3.0"], current_installed: true });
    expect(playButton(state, false)).toEqual({ label: "Play", action: "play", note: null });
  });

  test("an unknown world protocol does not block play", () => {
    const state = offer({ installed: ["v0.3.0"], current_installed: true, server_protocol: null, compatible: null });
    expect(playButton(state, false).action).toBe("play");
  });

  test("a version for other worlds cannot be installed or played", () => {
    const state = offer({ server_protocol: 15, compatible: false });
    const button = playButton(state, false);
    expect(button.action).toBe("none");
    expect(button.note).toContain("protocol 14");
    expect(button.note).toContain("protocol 15");
  });

  test("shows the error when the channel has no version", () => {
    const state = offer({ version: null, error: "this build has no release key" });
    expect(playButton(state, false)).toEqual({
      label: "Not available",
      action: "none",
      note: "this build has no release key",
    });
  });

  test("does nothing while the game runs", () => {
    const state = offer({ installed: ["v0.3.0"], current_installed: true });
    expect(playButton(state, true).action).toBe("none");
  });
});

describe("describeExit", () => {
  test("is quiet after a clean exit", () => {
    expect(describeExit({ code: 0 })).toBeNull();
  });

  test("names the exit code", () => {
    expect(describeExit({ code: 101 })).toBe("The game stopped (code 101).");
  });

  test("says so when a signal ended the game", () => {
    expect(describeExit({ code: null })).toBe("The game stopped (no exit code).");
  });
});

describe("percent", () => {
  test("rounds down and stays in range", () => {
    expect(percent(1, 3)).toBe(33);
    expect(percent(5, 5)).toBe(100);
    expect(percent(9, 5)).toBe(100);
    expect(percent(1, 0)).toBe(0);
  });
});

describe("accountView", () => {
  test("shows Sign in before the first answer and when nobody is signed in", () => {
    expect(accountView(null, false)).toBe("signed-out");
    expect(accountView({ signed_in: false, name: null }, false)).toBe("signed-out");
  });

  test("shows the name and Sign out when signed in", () => {
    expect(accountView({ signed_in: true, name: "Sam" }, false)).toBe("signed-in");
  });

  test("shows Signing in while a sign-in waits, whatever the state", () => {
    expect(accountView({ signed_in: true, name: "Sam" }, true)).toBe("signing-in");
    expect(accountView(null, true)).toBe("signing-in");
  });
});

describe("accountName", () => {
  test("uses the saved name", () => {
    expect(accountName({ signed_in: true, name: " Sam " })).toBe("Sam");
  });

  test("falls back when the name is missing or blank", () => {
    expect(accountName({ signed_in: true, name: null })).toBe("your account");
    expect(accountName({ signed_in: true, name: "  " })).toBe("your account");
  });
});
