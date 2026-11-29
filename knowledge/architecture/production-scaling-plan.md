---
type: Design
title: "Plan (proposed): Scaling vox.fail in Production"
description: "Four steps in order (cap and protect, fix the pose fan-out in software, right-size the container, split services), with Cloudflare's prices and the three production-specific load problems found; nothing built or measured."
tags: [architecture, design, proposed, scaling, cloudflare, operations, networking, costs]
generated: { by: agent/mcp, at: "2026-11-29T04:06:30Z" }
status: draft
stale_after: 2027-01-28
---

# Plan (proposed): Scaling vox.fail in Production

Proposed 2026-11-28. Read from the code and arithmetic; nothing here is built, measured or load-tested. Work: epic `vox-6iq.5` (15 beads), plus `vox-6iq.1.16` to `.1.18`, `.1.9` and `.1.10`.

## The order, and why
Software first, then a bigger container, then splitting services. The limit is traffic that grows with the square of the player count (`status/player-capacity-estimate`); a bigger container barely moves that, and fixing it first keeps the bill small.

## Three production-specific problems (read from code)
- **The front page is a load source.** Every eligible visitor calls `/api/worlds`, which the Worker passes to the container uncached, then opens a watcher socket to the first world (`apps/site/src/components/LiveWorld.tsx`). That wakes the container, holds it awake while the tab is open, and sends the visitor every pose. A watcher with no view gets everything; the cap is 200 a world. This contradicts the hosting design's "browsing vox.fail never wakes the container".
- **Every message crosses a JavaScript relay.** World sockets are relayed message by message through the Durable Object (`apps/edge/src/container.ts:110-111`): about 27,000 messages a second at 30 players, through one isolate.
- **Sign-ins compete with the worlds.** Argon2 runs four at a time (`HASHING_AT_ONCE`, `bins/vox-directory/src/lib.rs:74`) on the same quarter of a vCPU as every world thread.

## Step 1: cap and protect (configuration, about a day)
- `--max-players 24` and `--max-watchers 20` in `deploy/docker/host.args` (the defaults are 100 and 200), so a world refuses rather than degrades. `vox-6iq.5.1`.
- The front page's live view becomes opt-in or connects only when a world has players; the Worker answers `/api/worlds` from a 60 s cache and never starts the container for it. `vox-6iq.5.2`.
- Password hashing concurrency as a flag, one at a time in production. `vox-6iq.5.3`.

## Step 2: fix the fan-out (software, the largest gain)
- Poses by interest: only to players within view, thinned with distance. `vox-6iq.1.16`.
- A still player sends one pose a second, not 30. `vox-6iq.5.5`.
- One frame a tick per recipient holding all its poses, so messages through the relay grow with players, not their square. `vox-6iq.5.6`.
- Watchers with no view get a default one. `vox-6iq.5.7`.
- A world pose rate of 15 a second with interpolation, kept only if it looks right; the avatar app's shows stay at 30. `vox-6iq.5.8`.
- One chunk-stream budget per world shared by the players joining (each has 1 MB/s today). `vox-6iq.5.9`.
- The bot load test before and after, and the caps set from it. `vox-6iq.1.17`, `.1.18`.

Expected together: a world from 25 to 40 players to 150 to 300 on a full core. An estimate.

## Step 3: right-size the container
A busy world thread wants a whole core; today everything shares a quarter of one (`instance: "basic"`, `apps/edge/src/container.ts:152`). Cloudflare's list (pricing page dated 2026-11-13); the hourly figure is our arithmetic, awake with the CPU fully used:

| Instance | vCPU | Memory | Cost an hour |
|---|---|---|---|
| basic (today) | 1/4 | 1 GiB | $0.03 |
| standard-1 | 1/2 | 4 GiB | $0.07 |
| standard-2 | 1 | 6 GiB | $0.13 |
| standard-3 | 2 | 8 GiB | $0.22 |
| standard-4 | 4 | 12 GiB | $0.40 |

Rates: $0.0000025 a GiB-second of memory (billed while awake), $0.000020 a vCPU-second (billed when used), egress $0.025 a GB after 1 TB a month in North America and Europe. Durable Objects: $0.15 a million requests, incoming WebSocket messages counted 20 to 1, outgoing free.

- Recommendation: standard-2 once more than about ten players at once is usual. The owner decides, with the load test and per-world numbers. `vox-6iq.5.11`.
- Egress is the larger cost as built: 30 players send about 22 GB an hour, so the included terabyte lasts about 45 hours, then about $0.55 an hour. Step 2 cuts this several times over.

## Step 4: split when one container is not enough
- The directory in its own small container, so sign-ins never stall worlds and it wakes fast. `vox-6iq.5.12`.
- Worlds in shards: a Durable Object and container per group of worlds. A container tops out at 4 vCPU, about three busy worlds. `vox-6iq.5.13`.
- What has to change: worlds reach the directory over an internal authenticated route, not localhost (`/api/world/*` stays refused from outside); a Litestream prefix per shard; neighbouring worlds on different hosts need the gateway links of `docs/design/gateway.md` (`vox-7jh.6`). Portal tickets already work across hosts.
- Escape hatch: a world busy for hours every day belongs on a plain server with dedicated cores and bundled egress; the systemd units and Helm chart are still in `deploy/`. `vox-6iq.5.14`.

## Alongside
Per-world numbers (players, watchers, bytes out, tick time) on the host's page and in the log, and health routes: without them there is no telling which step is needed next. `vox-6iq.5.10`, `.1.9`, `.1.10`.

Related: `status/player-capacity-estimate`, `architecture/deployment`, `status/project-audit-2026-11-28`.
