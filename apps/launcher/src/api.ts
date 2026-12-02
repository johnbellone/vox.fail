// The page's calls into Rust. Each name is one of the commands in
// bins/vox-launcher/src/lib.rs; the page calls nothing else, and listens to the events it emits.
// Field names match the Rust structs (serde serializes them as written there).

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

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

/** What versions_state returns: what a channel offers and what is on disk. */
export interface VersionsState {
  channel: string;
  version: { id: string; protocol: number } | null;
  installed: string[];
  current_installed: boolean;
  /** The protocol vox.fail's worlds speak; null when it could not be read (play is not blocked). */
  server_protocol: number | null;
  /** null when either protocol is unknown. */
  compatible: boolean | null;
  error: string | null;
}

/** The `install-progress` event: bytes of the files checked or fetched so far. */
export interface InstallProgress {
  version: string;
  done_bytes: number;
  total_bytes: number;
}

/** The `game-line` event: one line the game printed. */
export interface GameLine {
  stream: "stdout" | "stderr";
  line: string;
}

/** The `game-exit` event. code is null when a signal ended the game. */
export interface GameExit {
  code: number | null;
}

/** Fetches the signed index and the worlds' protocol. Network trouble comes back in `error`. */
export function versionsState(channel: string): Promise<VersionsState> {
  return invoke<VersionsState>("versions_state", { channel });
}

/** Installs the channel's version for this system. Progress arrives as `install-progress`. */
export function installChannel(channel: string): Promise<void> {
  return invoke<void>("install_channel", { channel });
}

/** Starts the installed version of the channel. Output arrives as `game-line` and `game-exit`. */
export function startGame(channel: string): Promise<void> {
  return invoke<void>("start_game", { channel });
}

/** The last 200 lines of vox.log, in the player's folder. */
export function gameLogTail(): Promise<string> {
  return invoke<string>("game_log_tail");
}

export function onInstallProgress(handler: (p: InstallProgress) => void): Promise<UnlistenFn> {
  return listen<InstallProgress>("install-progress", (e) => handler(e.payload));
}

export function onGameLine(handler: (l: GameLine) => void): Promise<UnlistenFn> {
  return listen<GameLine>("game-line", (e) => handler(e.payload));
}

export function onGameExit(handler: (x: GameExit) => void): Promise<UnlistenFn> {
  return listen<GameExit>("game-exit", (e) => handler(e.payload));
}

/** What account_state and sign_in return: whether a credential is kept, and the account's name. */
export interface AccountState {
  signed_in: boolean;
  name: string | null;
}

/** Whether a credential is kept in the system keychain. */
export function accountState(): Promise<AccountState> {
  return invoke<AccountState>("account_state");
}

/**
 * Signs in through the system browser. Resolves when the sign-in is done and rejects when it is
 * cancelled, runs out (five minutes) or fails.
 */
export function signIn(): Promise<AccountState> {
  return invoke<AccountState>("sign_in");
}

/** Ends the sign-in that is waiting; the pending signIn() then rejects. */
export function cancelSignIn(): Promise<void> {
  return invoke<void>("cancel_sign_in");
}

export function signOut(): Promise<void> {
  return invoke<void>("sign_out");
}

/** The `signed-out` event: the credential was refused or removed. */
export function onSignedOut(handler: () => void): Promise<UnlistenFn> {
  return listen<null>("signed-out", () => handler());
}

export type AccountView = "signed-out" | "signing-in" | "signed-in";

/** Which of the three account controls to show. Pure: it makes no calls. */
export function accountView(state: AccountState | null, signingIn: boolean): AccountView {
  if (signingIn) return "signing-in";
  return state?.signed_in ? "signed-in" : "signed-out";
}

/** The name to show for a signed-in account; the name may be missing from the saved file. */
export function accountName(state: AccountState): string {
  return state.name?.trim() || "your account";
}

export type PlayAction = "install" | "play" | "none";

export interface PlayButton {
  label: string;
  action: PlayAction;
  /** Why the button does nothing, when it does not. */
  note: string | null;
}

/** The one main button: Install, Update or Play, or nothing to press. Pure: it makes no calls. */
export function playButton(state: VersionsState | null, running: boolean): PlayButton {
  if (running) return { label: "Playing", action: "none", note: null };
  if (!state) return { label: "Checking", action: "none", note: null };
  if (!state.version) {
    return { label: "Not available", action: "none", note: state.error ?? "No version on this channel." };
  }
  if (state.compatible === false) {
    return {
      label: "Not ready",
      action: "none",
      note: `${state.version.id} does not match the worlds yet (it speaks protocol ${state.version.protocol}, they speak protocol ${state.server_protocol}).`,
    };
  }
  if (!state.current_installed) {
    return { label: state.installed.length > 0 ? "Update" : "Install", action: "install", note: null };
  }
  return { label: "Play", action: "play", note: null };
}

/** What to say after the game stops, or null for a clean exit (code 0). */
export function describeExit(exit: GameExit): string | null {
  if (exit.code === 0) return null;
  if (exit.code === null) return "The game stopped (no exit code).";
  return `The game stopped (code ${exit.code}).`;
}

/** Bytes done as a whole percent from 0 to 100; 0 when the total is not known. */
export function percent(done: number, total: number): number {
  if (total <= 0) return 0;
  return Math.max(0, Math.min(100, Math.floor((done / total) * 100)));
}
