# Playtest: Limbo, the station and the fall onto home (2026-12-02)

A local run of the whole way in (ADR 0004 as amended by ADR 0007; bead vox-81l.6), with the
real client drawing each moment (the client's screenshot mode, `bins/vox-client/src/lib.rs`).
Native desktop client, release build, one `vox-host` on `127.0.0.1:7890` with `limbo@7780`,
`home@7781` and `orbit@7784`, `--limbo :7780 --trust-moves --no-snapshots`. `VOX_TIME=11`
keeps the hour at 11:00 through every world (the planet's clock follows the wall clock, and the
yard's local time was night during the run). Not run in a browser.

## What happened

| Moment | Picture | What it shows |
| --- | --- | --- |
| Joining | [limbo5.png](fall-playtest-2026-12-02/limbo5.png) | Limbo: white with no horizon, "Respawning possible in 1 s". |
| After 75 s in Limbo | [limbo75.png](fall-playtest-2026-12-02/limbo75.png) | Sent on automatically after 60 s (`[world] through a portal to …/w/7784/ws`): the station's Hub, the Planet Gate ahead showing the yard. |
| 250 km, from the station | [o250b.png](fall-playtest-2026-12-02/o250b.png) | Home's own map on the globe: sea, coasts, cloud, the rim. |
| 100 km | [o100.png](fall-playtest-2026-12-02/o100.png) | The re-entry glow at the rim. |
| About 2 km, in orbit's descent | [day9.png](fall-playtest-2026-12-02/day9.png) | The coast below at true scale, from home's map. |
| About 1.8 km, after the crossing | [new22.png](fall-playtest-2026-12-02/new22.png) | On `atlas-home-39-154`: the same coast and look; the client logged `preparing …/w/7781/ws`, then the crossing. |
| About 300 m | [low40.png](fall-playtest-2026-12-02/low40.png) | The tile's far field takes over (paler, striped, a hard edge: follow-up bead vox-g6d). |
| Landed | [day38.png](fall-playtest-2026-12-02/day38.png) | On the yard's path in front of the house. |

## Numbers as tuned

- **Limbo:** Respawn after 5 s, automatic after 60 s (`data/levels/limbo.json`).
- **Orbit's descent:** 32,000 blocks (8 km) below the station stand for 250 km down to 2 km, on a
  log curve (`vox_core::travel::descent_altitude_km`); falling at 9.81 m/s² up to 120 m/s, about
  73 s from rest at the station to the bottom (12 s to reach 120 m/s) (`orbit` settings `falling`).
- **The crossing:** Prepare about 3 s ahead (about 1,440 blocks above the bottom at 120 m/s), the
  bottom accepted within 40 m of it; arrival 8,000 blocks (2 km) above the yard on the landing
  tile, whose bounds reach 8,192.
- **The last 2 km:** at the planet tile's default fall (60 m/s, `Motion::sane` caps the carried
  120 m/s at 70 on arrival), about 33 s to the ground.
- **The sky:** orbit look above 100 km, earth look below 20 km, the globe map above 100 km and
  true scale below 40 km, the re-entry glow from 120 to 40 km peaking at 70.

## ADR 0004 decisions not met, or met another way

- **2 (stream before crossing):** the prepared world's chunks serve the doorway's echo and are laid
  in at the crossing, but are not drawn in the current scene before it; on the way down the
  planet's map stands in for them (vox-81l.5). The one-socket switch on one host is ADR 0005 step 3.
- **4 (fail safe):** a faller asking for the way down is held a block above the bottom until the
  answer; nothing slows the fall earlier when the destination isn't ready.
- **5 (the planet frame):** built as the orbit's `planet_below` and `down {url, y}` settings, not a
  `frame {planet, surface, altitude_m}` key.
- **9 (falling numbers):** the planet tiles keep the default fall (22 m/s², 60 m/s), not 9.81 and
  55; water now holds a fall to a sinking 4 m/s (client body; `controls.rs` `WATER_FALL`).
- **10 (what you see on the way down):** the planet's map, not far tiles coloured by simulation
  summaries; the far field near the ground needs work (vox-g6d).

## Not checked

- A browser (wasm) run, and two players watching each other fall.
- Crossing an atlas edge on foot (covered by tests; not filmed).
