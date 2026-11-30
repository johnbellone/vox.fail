---
type: Decision
title: "Decision: Open-issue sweep of 2026-11-29 (editor money rules, authority, release tags, Steam ticket)"
description: "Rules settled while working the 18 open GitHub issues: portal limits in metres, idempotent portal purchases, net-block authority, avatar-v tags, draft-then-publish releases, Steam ticket sign-in design."
tags: [decision, editor, authority, release, steam]
generated: { by: agent/mcp, at: "2026-11-30T00:59:51Z" }
status: stable
---

# Decision (shipped on branch issues-triage)

Triage and results: `docs/design/issue-triage-2026-11-29.md`; editor audit: `docs/design/editor-13-audit-2026-11-29.md`.

- **Portal limits (#51):** one set in metres in `vox_core::edit` (2 to 4 m wide, 3 to 8 m tall), used by the world and the directory; the page's copy is checked by a test.
- **Portal purchases (#54, #53):** the directory's idempotency key is (world, account, edit id, hash of the request body), not the connection. Editor edit ids start at a random per-page base below the hand-prop range. A refunded (409) request is terminal. Undo of a paid portal refunds nothing and its redo is refused; a better rule is bead `vox-6iq.4.18`.
- **Undo (#52, #55):** a refused step is kept only if the refusal may pass later; a later build relying on a cell removes it from earlier builds' undo; kept builds survive a reconnect for signed-in accounts (bounded), the page side is `vox-6iq.4.17`.
- **Authority (#50):** only net new blocks count (debt kept per account, up to 4800); presence minutes need movement; fire burnouts charge the igniter. The 60-a-day cap stays the real limit; the cross-world and Sybil gaps are beads `vox-6iq.2.13` to `.18`.
- **Releases (#42, vox-4un, #39):** Block Avatar tags are `avatar-v*`, Vox's `v*`; releases are created as drafts, filled, then published (immutable releases refuse later uploads); Steam depots are staged from `deploy/steam/client-assets.txt` by one script.
- **Steam ticket sign-in (#36):** `POST /api/steam/ticket`, ticket lowercased and single-use, `identity=vox-directory`, app id checked, Steam outages answer 503 without counting as failures, 30 sign-ins per SteamID per window; family-shared borrowers get their own accounts; client side is beads `vox-9re`, `vox-cx8`. Unverified against real Steam.
- **Water (#58):** the vertex swell fades to zero at the full-detail distance so ring water continues flat.

# Related Concepts
- [Decision: Authority Cannot Be Sent](authority-not-transferable.md): Authority earning rules changed in the same sweep (net blocks, moving minutes)
