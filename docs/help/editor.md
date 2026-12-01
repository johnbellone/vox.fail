# The editor

The editor changes a world while you stand in it. Go to `/edit?world=` and the world's id, as
in `/edit?world=yard`. You sign in as you do to play, and the editor starts the world in edit
mode on the same canvas.

## Opening the editor

- The editor shows the world's name, the tools on the left, and the list of what is in the world.
- **Undo** and **Redo** are at the top. They undo your own changes only (see below).
- The badge shows how many other people are in the world with you, and that the page is live.
- Everyone starts in **Basic**. The switch to **Advanced** appears only for the world's owner and
  its editors; everyone else sees just "Basic".

## Basic tools

Basic lets you change your own plot. A plot is a square of 64 × 64 blocks you have claimed
(see [Building](building.md)).

- **Select** picks and moves things. Pick a thing in the world or in the list to open its panel.
- **Blocks** shows the block palette. Choose a block, then build with it.
- **Portal** marks a spot in your plot; a form opens there. A portal is 8 to 16 blocks wide and
  12 to 32 blocks tall (2 to 4 m wide, 3 to 8 m tall). A plot holds two of your portals at most, and each portal costs 30
  Authority.
- **Prop** shows the prop catalogue while it is held. Choose a prop, then mark a spot. A prop
  needs something to stand on (the floor, or a wall, a ceiling, water or a table, as the prop
  allows), and nobody can put a block where a prop stands; if what holds a prop up is broken, the
  prop goes. A plot holds 64 props. If the catalogue is empty, the world accepts no props yet.

The ghost of a portal or prop you are placing turns red where you can't place it, and the reason
shows on screen: "that's not yours" outside your plot, "that's out of reach" beyond 8 m. Where you
can place it, it stays neutral. You can place only within 8 m of you.

### Pairing portals

A portal leads to a world, or to another of your portals. To make a pair, choose "my other
portal" where the form asks where it leads, and pick one of your keys: the key names the other portal. Pairs run both ways: the
other end is turned to lead back. The keys you can pick are the portals you have made, listed
in your inventory.

Your own portals can be moved, turned and resized in your plot (the form keeps a portal 8 to 16
wide and 12 to 32 tall). The name of a portal you made
is fixed once it is made.

## Moving and turning things

Select a portal or a prop and its handles appear on the ground and at the top of a portal.

- Drag the disc at the sill (or at a prop's foot) to move it.
- Drag the ring around it to turn it.
- Drag the knob at the top corner of a portal to resize it.

A drag stops at the edge of your reach: you can move a thing only within 8 m of you. A thing more
than 8 m away can still be selected. If a drag starts on one (or you walk out of reach of it during
a drag), a doorway's outline turns red and "that's out of reach" shows on screen; a prop shows only
that notice. Letting go sends nothing.

Right click drops a drag without changing anything.

## Undo and redo

Undo takes back your last change, and redo puts it back. The editor keeps the last 100 changes.
Undo only ever takes back your own changes. If someone else has changed the same thing since,
the undo is refused and nothing is overwritten.

A paid portal costs 30 Authority. Taking one back with Undo refunds its Authority only if you
placed it within the last minute; after that, it is gone with no refund. Putting a paid portal
back as a new purchase costs 30 Authority again. Undo and Redo ask first when they would do either,
and say which one it is.

## Advanced

Advanced is for the world's owner and its editors (the owner may add up to 32 editors). It adds:

- **Any destination** for a portal: a world, your other portal, a spot in this world ("here"),
  an address ("url"), or a dungeon ("dungeon").
- **World settings**: the sky, the time of day, the weather, the clouds, the relief of the
  ground, the water, the quick blocks (the `hotbar` setting), and on an atlas tile the edges that lead on.
- **Spawn** and **Objective**: where players start, and a place with a radius to reach.
- **Add node**: a graph node, with its kind, size, recipe and seed, and a **Build** button that
  asks the server to build it. Nodes show as outlines, and the selected one as a preview of what
  it builds, with its block count. Undo takes a build back too, block by block, leaving any block
  someone has changed since; a message in the world says how many were left.

Advanced does not change a player's own portal, which is read-only there. The world's settings
cannot be removed, and the last spawn cannot be removed.
