---
type: Decision
title: Closed alpha banner and reports filed as GitHub issues
description: "For the closed alpha every site page shows a dismissable test-environment banner, and a Report / Suggest form lets anyone file bugs, ideas, avatar and prop requests as GitHub issues through the directory, no GitHub account needed."
tags: [decision, alpha, github, directory, site, reports]
generated: { by: agent/mcp, at: "2026-11-29T04:57:12Z" }
status: stable
---

## Decision

- **Banner:** `apps/site/src/components/AlphaBanner.tsx`, rendered by `Shell` on every page. Wording and the on/off switch are the `ALPHA` constant in `apps/site/src/report/alpha.ts`. Dismissal lasts for the browser session (sessionStorage). On `/play` it floats at the top centre (`mount(..., { game: true })`).
- **Form:** `apps/site/src/components/ReportDialog.tsx`, opened from a fixed bottom-right button on every page and from the banner. Kinds: bug, enhancement, avatar, prop, each with its own prompts. The reporter sees the context before sending. Context (`apps/site/src/report/context.ts`): the page path with secret-looking query values removed, the user agent, the screen, the time, the build id (`__VOX_BUILD__` from `build.ts`), the world on /play and /edit (`setPageContext`), the player's position in blocks, and the last 20 console errors with secrets scrubbed. The dialog uses plain fetches, so an outage doesn't redirect away and lose the text.
- **Position:** the browser client exports `position()` (`bins/vox-client/src/lib.rs`, kept each frame by `web::remember_position`). It returns `{"x","y","z"}` JSON in blocks, or an empty string before the player is in a world. The page reads it with `playerPosition()` (`apps/site/src/game/wasm.ts`), which returns nothing for an older client. The directory writes it to the issue only when all three numbers are finite and within 10,000,000 blocks of the origin; otherwise it drops it without refusing the report.
- **Filing happens in vox-directory**, not the edge Worker: `POST /api/report` (`bins/vox-directory/src/reports.rs`). The token is `VOX_GITHUB_TOKEN`, a fine-grained token with Issues: read and write on johnbellone/vox.fail. `VOX_GITHUB_REPO` overrides the repository. Without the token the endpoint answers 503 and the form points at GitHub.
- **Hardening:**
  - Requests are JSON only.
  - The kind and fields come from fixed lists.
  - Text is capped: title 120, description 4000, each field 2000, 8000 in all.
  - Control, bidi and zero-width characters are stripped.
  - User text goes into longer-than-needed code fences, and `@` in the title is defused.
  - The name comes from the session, only on opt-in, and inside a code span. No account id or IP is written.
  - A honeypot field catches simple bots (202, nothing filed).
  - Rate limits: guest IP 3 an hour / 10 a day; account 5 an hour / 20 a day; signed-in IP 10 an hour / 30 a day; global 60 an hour / 200 a day.
  - If the labels are rejected (422), the issue is retried without them.
- **Labels:** `alpha` plus one of `bug`, `enhancement`, `avatar` or `prop`. The owner creates them.

## Why

- Friends and family testers mostly have no GitHub account.
- The directory already holds sessions, the visitor address and the reqwest client, so the per-account limits and the opt-in name are straightforward there.

## Not done (follow-ups)

- Screenshot attachments: the GitHub API can't attach images without a separate host.
- The desktop client.
- A CAPTCHA.
- Storing reports in the database.

# Related Concepts
- [Work Tracking: GitHub Issues, beads and okf](../convention/work-tracking.md): reports from users become GitHub issues
- [Decision: Haiku Writes, Sonnet Reviews](haiku-writes-sonnet-reviews.md): how this work was reviewed
