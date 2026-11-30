# Worlds and portals

A Vox world is a shared block space. What people build in it stays. You can walk between
worlds through portals.

## The Void

The Void is the first world. It is an ethereal, flat, luminous space: a pale polished floor,
25 km across, going on into a bright haze, with three moons faint in the light. There is room
to build almost anywhere. You arrive in a circle of pale pillars with glowing tops.

- To the north stands the **First Gate**, a lone doorway. It leads to the yard.
- To the west is the black **Ember Door**. It leads to the islands.
- To the east is the **Tide Door**. It leads to the Dark Sea.
- To the south is the **Low Door**. It leads into the Crypt, a dungeon for raid parties: each party
  gets its own copy.

Far off in the haze there is a stair to nowhere, some monoliths and empty doorframes.

## The yard

The yard is the world on port 7781. Its sky is the earth sky: sun, clouds and stars. On earth
the time of day can change. An echo of the yard shows through the First Gate in the Void.

## The islands

The islands are the old floating islands in dark fog, on port 7782. The sky has three veiled
moons. The Ember Door in the Void leads here.

## The Dark Sea

Black water under a gale, rolling in big swells, on port 7783. You arrive on the Landing, with the
Tide Door back to the Void and the **Sky Door** up to orbit. A lantern-lit pier runs north to the
lighthouse, and stacks of basalt, an arch and a wreck stand out of the sea.

## Orbit

A station 250 km above the planet, on port 7784, with a black sky, hard sunlight and light
gravity. You arrive in the Hub under its glass dome, where the **Down Gate** leads back to the
Dark Sea. A truss runs east and west with solar wings, and a lander is docked to the north.

## The Crypt

The Crypt is a dungeon behind the Low Door in the Void. Your raid party's leader starts a raid on
it, and the party walks in through the Low Door to its own copy, which nobody else can enter. The
raid is won when one of you reaches the altar. A copy is gone an hour later, or once it has been
empty for five minutes.

## Portals

Walk into a portal to cross to another world. A portal can show its destination before you
step in: look for an echo, faint at first and solid up close. Walk through and you are there.

If nobody answers on the other side, you are put back where you were.

You can also open portals of your own inside a plot you own (30 authority; see below).

## Weather

Each world has its own air, shared by everyone in it. Weather sets how far you can see, the
fog round you, the clouds, rain or snow, and which way flames and water move. The bar at the
bottom of the screen shows the air where you stand.

The weather commands below are typed into the Block Avatar app's control page when it is
joined to a world (see [the avatar manual](../avatar/manual.md)); the Vox client has no
command box.

Commands:

- `world:weather:<name>`, where `<name>` is one of: clear, haze, mist, fog, luminous, rain,
  storm, windy, snow
- `world:wind:8:270` (speed in m/s, and the direction it blows from: 270 is west)
- `world:humidity:0.9`
- `world:temperature:-3`
- `world:time:18.5` or `world:time:auto` (on earth skies; `auto` is a day every 24 minutes)
- `world:clouds:0.7`

## Fire, snow and icicles

A `fire` block lights the wood next to it. Place one against a log, plank, leaf or tree root that
you may build on, and the fire spreads through the wood, faster in warm, dry, windy weather.
Leaves burn away. Logs and planks char and stay where they are, and a whole tree burns down to
a charred trunk. Rain puts a fire out where the rain can reach it.

Fire does not spread into a plot that the person who lit it may not build on. Claim a plot to
keep your builds safe; a build outside a plot can burn.

Snow falls on the ground in cold weather and melts when it warms. It settles on leaves and round
the roots of trees, and a strong gust blows it off. When the air is between -6 and 2 °C, icicles
hang under the edge of a snowy roof.

In rain, ground the sky can see gets wet and dries again in dry air, and wet ground resists fire.

## Plots, authority and raids

Authority is the currency every world shares. You start with 25, and you earn more by moving
about in worlds and building. Every ten minutes you move in a world earns one. Minutes you stand
still or only talk do not count, and neither does the first minute after you enter a world. Every
200 blocks you add net earns one: a block placed into air adds one, and a block you break takes
one away. Later placements pay that off. The debt is kept for your account in that world, up to
4800 blocks, and it is not carried to other worlds. Placing over a block, or placing and breaking
the same one, adds nothing. A block that fire burns out counts as broken, against the player whose
fire lit it. Up to 60 a day. A plot (20 authority) is 64 × 64 blocks, which only you, or a group you
share it with, can build in. A raid is for a raid party: its leader pays 10 authority; when two or more party members spend
ten minutes in a world together within the hour, each member who is there gets a trophy and 15
authority (up to twice a day).

## Running your own world

To run a world of your own, see [Vox: playing and running worlds](../vox/README.md).
