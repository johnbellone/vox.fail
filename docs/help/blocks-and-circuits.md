# Blocks and circuits

Blocks come in families. Some of them work: they open, switch and carry charge. This page says
what is there and how to use it. Moving, placing and the quick blocks are on the
[Building](building.md) and [Controls](controls.md) pages.

## Block families

Blocks are kept in groups:

- **Natural**: mud, clay, red sand, sandstone, moss, ice, straw bales and the like.
- **Stone**: granite, limestone, slate, marble, tuff, stone bricks and more.
- **Wood**: logs, planks and leaves of birch, spruce, acacia, cherry and walnut.
- **Ores**: ores (coal, iron, copper, gold and others) and solid blocks of them.
- **Colours**: cloth, stucco and clay in sixteen colours, from white to pink.
- **Glass**: glass in the same sixteen colours.
- **Works**: levers, buttons, pressure plates, lamps, lanterns, torches, and the parts of a circuit.

The first blocks of the game (grass, dirt, stone, sand, water, magma and so on) belong
to no group and come first.

## Shapes

Many blocks come in more shapes than a cube. A shape is the same material in a new form:

| Shape | Made of |
| --- | --- |
| Slabs and stairs | stone, bricks, sandstone, the six woods' planks, copper, gold and iron blocks |
| Fences and gates | the six woods' planks |
| Walls | cobblestone, stone bricks, bricks and sandstone kinds |
| Panes | glass, in each colour |
| Carpets | cloth, in each colour |
| Doors and trapdoors | the six woods' planks, and iron |
| Paths | dirt |

## Using things

Aim at a block and press **Place** (right mouse button, or left trigger on a controller). If the
block works, Place uses it and does not build against it. You must be within reach, as for
placing a block.

- **Doors, gates and trapdoors**: anyone in reach can open or shut them. A door is a grid of
  panels. Using one panel opens or shuts the panels joined to it, up to 64 at a time.
- **Buttons**: anyone in reach can press one. It springs back after 2 ticks (a tick is half a
  second), so it gives a short pulse.
- **Levers**: you need the right to build there, as for placing a block, since a lever stays on
  until someone turns it off. Inside a plot, that means you or your group.
- **Pressure plates**: you cannot use one by hand. A plate goes down while a player stands on it
  and comes up when nobody does. The world looks at players twice a second, so someone who runs
  across a plate fast can miss it.

## What charge does

A lever that is on, a pressed button, a pressed plate and a generator are **sources**. A source
gives charge, up to 15. **Wire** carries it and loses 1 for each block, so wire reaches at most
14 blocks from a full source. Charged blocks glow.

- **Conductors**: wire, the other circuit parts, iron, copper and gold blocks, and water carry charge. So
  does any block that is soaked (wet at 4 or more).
- **Lamps** light when charged. A lamp is dark until it is.
- **Doors, gates and trapdoors** open while charge reaches them and shut when it stops.
- **Relays** pass charge on from behind to the front after a delay of 1, 2, 4 or 8 ticks.
- **Inverters** give charge in front when nothing charges the input behind.
- **AND, OR and XOR gates** read the blocks on their left and right as you face their front, and
  give charge in front.
- **Sensors** give charge while a player is within 8 blocks.

Taking the source away clears the charge it made. A charge on a block never outlives its source.

## What reacts

Some blocks change each other. These changes happen by chance, so they can take a moment.

- **Magma and water**: magma with water above it turns to obsidian. Magma with water beside it
  turns to basalt.
- **Heat melts**: snow beside magma, a fire block or a burning block melts. It leaves the ground
  below it wet. Ice and dense ice beside magma or a fire block turn to water.
- **Charge can start a fire**: a charged block beside something that burns can set it alight.
- **Water puts fire out**: a burning block that is soaked goes out and is left charred. Soaked
  blocks do not catch.
- **Mud**: dirt that is soaked through turns to mud, and the mud turns back to dirt when it dries.

In a plot, reactions change no blocks, so a plot keeps what you built. Wetness can still change.
The rules are in [Building](building.md#where-you-can-build).

## Controls for blocks

| Action | Keyboard and mouse | Controller |
| --- | --- | --- |
| Use what you aim at, or place | Right mouse button | Left trigger (LT) |
| Choose a quick block | 1 to 9, or the mouse wheel | Right bumper (RB), left bumper (LB) |
| Open the Blocks screen | E | North (top face button; Y on an Xbox pad) |

The Blocks screen shows every block. Choose one to put it in your hand. The block wheel is off for
now.
