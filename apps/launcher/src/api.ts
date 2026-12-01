// The page's calls into Rust. Each name is one of the three commands in
// bins/vox-launcher/src/lib.rs; the page calls nothing else. Field names match the Rust structs
// (serde serializes them as written there).

import { invoke } from "@tauri-apps/api/core";

/** What launcher_info returns. */
export interface LauncherInfo {
  version: string;
  platform: string;
  data_dir: string;
  /** false until the build has a real updater key (the placeholder turns updates off). */
  updates: boolean;
}

/** An update the update server offers. */
export interface UpdateInfo {
  version: string;
  notes: string | null;
}

export function launcherInfo(): Promise<LauncherInfo> {
  return invoke<LauncherInfo>("launcher_info");
}

/** The offered update, or null when the launcher is current (or updates are off). */
export function checkUpdate(): Promise<UpdateInfo | null> {
  return invoke<UpdateInfo | null>("check_update");
}

/** Downloads and installs the update, then the launcher restarts. Rejects if that fails. */
export function installUpdate(): Promise<void> {
  return invoke<void>("install_update");
}

/** The line shown after a check. Pure: it makes no calls. */
export function describeUpdate(update: UpdateInfo | null): string {
  if (!update) return "The launcher is up to date.";
  return `Launcher ${update.version} is available.`;
}
