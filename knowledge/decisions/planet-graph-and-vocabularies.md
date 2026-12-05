---
type: Decision
title: "Decision: a planet graph of generated sites, per-world vocabularies, refinement by Claude"
description: The planet generator places sites with roles as world-graph intent nodes from a per-world vocabulary; stock recipes draw them at once; Claude refines them ahead of players into reviewed recipes stored once per planet.
tags: [decision, proposed, planet, world-graph, generation, claude, vocabulary]
generated: { by: agent/mcp, at: "2026-12-05T12:33:25Z" }
status: draft
---

Decided with the owner on 2026-12-05 (bead `vox-d7v`). Design: `docs/design/planet-graph.md` (proposed, nothing built).

## Decisions

- **Planet graph.** The planet generator emits world-graph nodes: groups (settlements) and members with roles, at `intent` detail, as a pure function of the seed, the planet map and the world's vocabulary. Never stored.
- **Roles, not kinds.** A blacksmith is `role: "smithy"` on a node of kind `house`; `vox_graph::Kind` stays the shape vocabulary.
- **The generator is generic; the words are data.** `vox-core` knows only terrain needs (a closed, append-only list), group structure, sizes and scores. Each world names a vocabulary file (group types, roles, needs, climate bands, stock recipes, `about` and `style` text for Claude). It can come in a signed pack. A tile records the vocabulary's content hash, so editing it changes only tiles made afterwards.
- **Stock recipes** from the vocabulary draw every marker at once; a world never waits for a model.
- **Claude refines ahead of players** in `vox-forge` (background, never on a world thread), reusing library recipes first; output is checked like a player's Build, reviewed by a person at first, then stored once per planet (`atlas-<id>.db`) and expanded locally by everyone.
- **Roles are gameplay facts** in `vox-core`, known before any art is refined.

## Choices the design makes (owner may change)

- Buildings go only on nearly flat ground, on a foundation, with the air above the floor cleared; `planet::column` and `planet::VERSION` are untouched.
- A group lies inside one tile, at least 32 m from its edges.
- Recipe-less container nodes (village) may span a tile (`MAX_CONTAINER_SIDE`, 1,024 blocks); building nodes keep `MAX_SIDE` 64.
- Edited (stored) chunks win; a refinement over an edited footprint is applied only as an undoable Build.

# Related Concepts
- [Design (proposed): World Graph and Generated Art](../architecture/world-graph-and-art-design.md): The world-graph design this extends to the planet.
