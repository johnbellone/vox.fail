---
type: Analysis
title: "Game Modes Only This Project Could Do (Ideas, 2026-11-28)"
description: "Ten game types and objectives built on what Vox has that other voxel games lack: server-run physics as a judge, a live editor, snapshots, relayed voice, forecastable weather, portals and the streamer app; none started."
tags: [project, gameplay, game-design, ideas, dungeons, portals, voice, weather]
generated: { by: agent/mcp, at: "2026-11-29T04:01:13Z" }
status: draft
stale_after: 2027-02-27
---

# Game Modes Only This Project Could Do (Ideas, 2026-11-28)

Proposals only: nothing here is decided or built. Each is chosen because it rests on something this project has and most voxel games do not. All fit the hard constraints (no likenesses, real voices only, no combat poses needed).

## The ten
1. **Server-judged build puzzles.** The walking physics is engine-free and runs on the server (`vox-core::body`). An objective can be "build a way from A to B in under 200 blocks", and the server walks a test body over it to judge. Contests, block-budget "golf" and daily challenges become cheat-proof with no human judge. Design bead `vox-6iq.2.11`.
2. **The keeper.** One player runs the live editor against a raid party inside a dungeon instance, placing doors, props and walls on a budget while the party runs it. The editor already works live through server-checked messages (`architecture/world-editor-design`). Design bead `vox-6iq.2.12`.
3. **Time as a mechanic.** Worlds have snapshots and restore (`vox-format`, `--restore-at`). A time-loop dungeon resets to its snapshot every ten minutes while the party keeps what it learned; build battles end in a time-lapse; "what changed?" puzzles compare two snapshots.
4. **Voice as a key.** The server relays voice and the codec is shared with it (`vox-voice`), so it can measure loudness. Rooms where the party must stay quiet; doors that open when everyone holds a note. Real voices only.
5. **Forecast play.** Weather is simulated on the server (`vox-core::weather`), so it can be forecast: "a storm reaches the yard in eight minutes; get a roof up". With block state (`vox-q6h`): fire brigades, snow-loaded roofs.
6. **Orbit drop.** Jump from the station and land on a target in the Void, scored on accuracy. Low gravity (`data/biomes.json`), the fall budget and the station fall (`vox-81l`) are built or planned.
7. **Courier routes.** Carry a parcel across worlds through player-built portals; fastest route wins and portal owners take a toll. The portal network becomes the map (tickets prove each hop).
8. **Blueprint relay.** In a party instance, one player sees a structure and can only talk; the others build it; the server scores the match block by block.
9. **Stream raids.** A streamer on the avatar app opens a portal, viewers arrive as the party, chat votes on modifiers; a recorded viewer question plays from a "message stone" prop as the quest.
10. **First footfall.** Atlas tiles are generated on first visit: the discoverer's name goes on the tile, and a daily seeded tile holds a generated ruin to find (`vox-graph` `expand`).

## Which first
Server-judged build puzzles and the keeper: both rest on finished systems, need no new art, and nothing else in the genre does them. Most of the others want prop `use` first (`vox-6iq.2.7`).

## Before any of them
The audit's view stands: build feel, prop `use` and visits as the economy come first (`status/project-audit-2026-11-28`), and a world holds 25 to 40 players as built (`status/player-capacity-estimate`), which bounds any mode that gathers a crowd.

Related: `status/project-audit-2026-11-28`, `architecture/economy-and-social`, `architecture/props-in-worlds`.

# Related Concepts
- [Player Capacity: An Estimate from the Code (2026-11-28)](../status/player-capacity-estimate.md): The per-world player limit that bounds any mode gathering a crowd.
