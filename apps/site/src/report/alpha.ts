// The closed alpha's warning: one place to word it and one switch to take it away after the
// alpha. The banner (components/AlphaBanner.tsx) hides for the rest of a browser session once
// dismissed, and comes back on the next visit, so nobody forgets what they're playing on.

export const ALPHA = {
  /** false: no banner on any page */
  on: true,
  /** the short label in front */
  label: "Closed alpha",
  text: "This is a test environment. Worlds, characters and items may be wiped at any time.",
} as const;

// sessionStorage, so it's per tab session: closed for now, back next visit
const KEY = "vox.alpha.dismissed";

/** The bit of Storage the banner needs, so tests can hand in their own. */
export type Store = Pick<Storage, "getItem" | "setItem">;

const session = (): Store | undefined => {
  try {
    return typeof sessionStorage === "undefined" ? undefined : sessionStorage;
  } catch {
    // storage can be switched off (privacy settings): then the banner simply always shows
    return undefined;
  }
};

/** Should the banner show? */
export function bannerShown(store: Store | undefined = session(), on: boolean = ALPHA.on): boolean {
  if (!on) return false;
  try {
    return store?.getItem(KEY) !== "1";
  } catch {
    return true;
  }
}

/** Hide the banner for the rest of this session. */
export function dismissBanner(store: Store | undefined = session()): void {
  try {
    store?.setItem(KEY, "1");
  } catch {
    // full or refused: it'll show again on the next page, which is harmless
  }
}
