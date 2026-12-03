---
type: Decision
title: "Decision: Lua (Luau) Triggers, Run by the World Server (accepted, built)"
description: "ADR 0003 accepted and built (2026-12-03): Luau via mlua 0.12 on the world server only; Trigger component (protocol 17), script blobs, level world.triggers and content-pack scripts; sandboxed deep-frozen VMs with points, a 2 ms tick budget in thread CPU time and memory limits; two-phase checked actions; switch-off rules incl. 'too slow'; the Crypt's altar is the first scripted trigger."
tags: [decision, accepted, built, scripting, lua, luau, triggers, world-format, content-packs]
generated: { by: agent/mcp, at: "2026-12-03T13:26:53Z" }
status: stable
---

# Decision: Lua (Luau) Triggers, Run by the World Server

**ADR 0003**, `docs/decisions/0003-lua-triggers.md`: proposed 2026-11-28, **accepted 2026-12-02, built 2026-12-03** (epic `vox-n4k`). Implementation design: `docs/design/scripting.md` (oracle-reviewed three rounds before code).

## Decided
1. **Luau via `mlua` 0.12 (features `luau`, `send`) on the world server only.** Clients receive `Component::Trigger` entities (wire protocol 17) but never run scripts; no browser VM, no piccolo.
2. **Where scripts come from**: a level's `world.triggers` with scripts in `<stem>.scripts/` (converted by `vox-convert` into the world folder's `scripts/<hash>.luau`), editors' trigger entities naming a script the world holds, and **content packs** (`scripts/*.luau` + `triggers.json`, no pack schema bump). Script blobs: UTF-8, at most 64 KiB, named by hash, in the world's `scripts` table and in snapshots.
3. **Authority**: level triggers act as World; an editor's trigger as that Account (re-owned by any edit but a pause; rechecked against the directory every 60 s, fail closed); pack triggers as Pack: only their own pack-only props within 16 m, notices, timers and state; no blocks, moves, doorways, channels or objectives.
4. **Sandbox**: an allow-list of globals, every reachable table frozen, `sandbox(true)`, no `pcall`/`xpcall`, pattern functions removed, string and table functions wrapped with caps and point charges; one environment per trigger instance.
5. **Budgets**: points per call (20,000), a 2 ms tick deadline in the world thread's CPU time shared by all calls (a call far past it, or three badly past it within the decay, is switched off as "too slow"), world VM 8 MiB, a VM per script pack 4 MiB (at most 4 script packs); caps on actions per call (32, 512 block cells), events, timers and triggers.
6. **Actions are judged two-phase** (`vox_core::trigger::check_batch`) and spent from buckets as one; nothing is half-applied. Script edits are logged as `script:<name>` and never count toward Authority.
7. **Switch-off**: 5 failures in 60 s, out of memory (blamed instance), a load error, a missing script, hogging the tick, a revoked owner; the reason is kept on the trigger (`off`).
8. **First use**: the Crypt's altar (objective, notice, crystal); script sharing between worlds goes through content packs; single-script copy waits for the editor's script panel (`vox-n4k.5`, deferred).

## Where
- `crates/vox-core/src/trigger.rs`, `crates/vox-format/src/script.rs`, `bins/vox-server/src/{scripting,script_host,triggers,packs}.rs`, `data/scripting/vox.d.luau`, `source/packs/crate-counter/`.

# Related Concepts
- [Design (phase 1 built): The World Format](../architecture/world-format-design.md): blobs and entities scripts join
- [Decision: The World Editor](world-editor.md): where scripts will be written
- [Decision (proposed): BSN Scenes for Drawing; Rooms and Openings for Indoor Culling](bsn-scenes-rooms-and-openings.md): rooms and openings as later trigger areas
- [Content packs](content-packs.md): packs that carry scripts
