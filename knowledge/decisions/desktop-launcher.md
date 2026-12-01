---
type: Decision
title: "Desktop launcher: Tauri, own workspace, R2 updates under an Ed25519 release key, owns vox://"
description: "A Tauri v2 launcher (outside Steam) installs, updates and starts vox-client from a signed, content-addressed index on R2, signs in with device credentials, keeps profiles, installs resource packs and world-required content packs, and owns the vox:// scheme."
tags: [decision, launcher, tauri, updates, release, mods, vox-client]
generated: { by: agent/mcp, at: "2026-12-01T21:12:16Z" }
status: stable
---

## Decision (owner, 2026-12-01)

- **Separate Cargo workspace** for `bins/vox-launcher` (Tauri v2); the root excludes it so CI needs no webkit. Engine-free `crates/vox-dist` (manifests, verify, object store) stays in the main workspace.
- **Update trust:** an Ed25519 release key signs `/dl/index.json`; public key built into the launcher; cosign and attestations kept for people (ADR 0007).
- **Hosting:** R2 behind the edge Worker under `/dl/` (index, per-platform manifests, objects by SHA-256).
- **Steam:** the Steam build does not use the launcher (waiting on Steam).
- **Mods in v1:** resource packs (client only) and content packs a world requires (`required_packs` on join, fetched by BLAKE3 hash from a directory registry). Scripted client mods later, WASM only, own ADR.
- **vox://** is owned by the launcher; sign-in links are taken only with a `state` the launcher issued; codes reach the client in `VOX_TOKEN` with `VOX_TOKEN_NOSAVE=1`.

## Where

- Design: `docs/design/launcher.md`
- ADR: `docs/decisions/0007-launcher-updates-and-links.md`

## Not done

Nothing is built yet; phases are in the design.

# Related Concepts
- [Signed release downloads](signed-release-downloads.md): the cosign signing kept beside the release key
- [vox-client and the web](../architecture/vox-client-and-web.md): the client the launcher starts
