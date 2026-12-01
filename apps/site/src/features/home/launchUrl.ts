// The link that opens the desktop app with a launch code: vox://login/<code>. The client takes
// the same characters (bins/vox-client/src/launch.rs), so a code outside them gives no link.

const CODE = /^[A-Za-z0-9._~-]{1,4096}$/;

/** The `vox://login/` link for a launch code, or null when the client would refuse the code. */
export function launchUrl(token: string): string | null {
  return CODE.test(token) ? `vox://login/${token}` : null;
}
