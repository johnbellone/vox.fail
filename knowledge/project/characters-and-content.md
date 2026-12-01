---
type: Fact
title: "Characters, Props, Sets and Content Licences"
description: "The 65 original rigged characters (including the 25-cat family), the props, sets and sounds, how they share one rig, and where every third-party asset comes from."
tags: [assets, characters, content, licences]
generated: { by: agent/mcp, at: "2026-12-01T22:58:24Z" }
status: stable
---

# Characters, Props, Sets and Content

All art is original voxel art made in this project, with MagicaVoxel sources in `source/vox/`. Third-party content is limited to a font, real audio recordings and test speech, all under open licences.

## Characters (data/characters.json: 65)

| Group | Count | Notes |
| --- | --- | --- |
| Main | 1 | **Blue**: an American pit bull terrier (blue nose, blue-grey coat, white blaze, rose ears, orange collar). First in the list, the default for new players and first runs. |
| Cast | 29 | White House staff, Secret Service agents, senators, representatives, police, riot officers, judge, reporter, rally-goers, executive, the original "lead" (red cap, overalls, beard); plus Yuzu the capybara, the Brain and Pub. All fictional except Pub (a real friend, with his agreement). |
| Animals | 35 | dog, rhino, donkey; the **cat family** (25: `cat` and `cat_*`, family "Cat": the classic grey tabby and 24 more, each its own coat and outfit); the peanut family (peanut and six "roasted peanut" outfits: army, medic, Miami detective, cook, garbage, riot) |

Every character shares **one rig** (`Character > Rig > Hips > Head, UpperArm/LowerArm L/R, UpperLeg/LowerLeg L/R`), one face kit (8 eye shapes, 4 brow shapes, 11 mouth shapes, 3 hand shapes) and the lead's 100 body clips, so any animation, face, hat or prop works on any character. About 1.85 m tall, 5 cm blocks. Cast members add their own clips from index 100; rig-built avatars from index 124.

## The cat family (tools/assets/build_cats.py)
- 25 cats: the classic grey tabby (`cat`, id kept) and 24 outfits, each on a different coat (orange tabby chef, black wizard, white astronaut, calico pirate, blue-grey knight, tortoiseshell detective, smoke ninja, cream royal, tuxedo sailor, ginger-and-white firefighter, chocolate barista, spotted rock star, lilac DJ, dilute-calico gardener, seal-point painter, grey-and-white scientist, cinnamon cowhand, flame-point ballerina, silver-tabby superhero, lucky beckoning cat, ruddy explorer, sphynx in a sweater, Maine Coon office cat, tabby-and-white in pyjamas).
- Every cat carries the same cat props (tuna can, fish, two balls of yarn, a cardboard box and three laser dots parented to `Rig` so they stay on the floor, a catnip mouse) and plays the same six cat emotes: Tuna snack, Catch a fish, Yarn ball, If I fits, Laser chase, Catnip. Each outfit adds two of its own (with its own props): eight own clips each, the avatar maximum.
- The tuna, fish, yarn and catnip mouse are also wardrobe hand items for anyone (`assets/props/cats/`, `bins/block-avatar/src/character/wardrobe.rs`).
- Each cat GLB is about 4 MB (the shared clips dominate), so the family adds about 100 MB to `assets/models/`.

## Other content
- **Props and effects**: 149 `.glb` files in `assets/props/` (lead, cast, roasted, wardrobe, cats). Wardrobe: 16 hats, 4 face pieces, 17 held items, fitted per head by `data/head_fit.json`. Ten characters have a second "bare head" so hats sit on hair, not on the cap.
- **Sets**: six voxel stages, 14 m wide, 6 m tall, 10 cm voxels.
- **Block textures**: 63 PNGs (colour, height, glow) for 19+ block types, drawn procedurally by `tools/assets/build_blocks.py`.
- **Portraits**: a head-and-shoulders picture per character, used on the viewer page and title cards.
- **Sound effects**: 6 real recordings from ESC-50 (CC0), trimmed and levelled.
- **Font**: Press Start 2P (SIL Open Font License).

## Test and demo audio (all real, unmodified human recordings)
Free Spoken Digit Dataset (CC BY-SA 4.0), LJ Speech (public domain), ESC-50 laughs (CC0/CC BY), vocadito singing (CC BY 4.0), LibriSpeech demos (CC BY 4.0), CMU ARCTIC questions, and a Praat pitch reference CSV.

## Rules
See `convention/hard-constraints`: no real-person likenesses, no trademarked characters, no synthetic voices, green medical cross, no police-assault poses. The cats' costumes are generic (no characters from elsewhere); the superhero cat has its own paw-print badge.

## Open product question (from docs/PROJECT.md)
Whether the lead's political-slogan cap suits a public store page and screenshots. It was kept off the app icon.

# Related Concepts
- [Prop Catalogue: Seventy Props and the Twelve-Prop First Wave](prop-catalogue.md): The proposed world props, which seed from the avatar props listed here.
- [Decision: The Cat Family (25 Cats, Shared Cat Props and Emotes)](../decisions/cat-family.md): Why the cats are a family with shared emotes and props
