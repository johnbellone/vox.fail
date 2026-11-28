# Vehicles: the first car (proposed)

Status: proposed, 2026-11-28. Brainstorm bead `vox-hu8`.

The first vehicle in Vox: a drivable fastback muscle car placed in the yard. It proves the
whole path a vehicle needs (model, entering and leaving, physics, the wire, the server's
check, other players seeing it) with one car in one world.

## Decisions

| Question | Decision |
| --- | --- |
| Scope | Model and driving, end to end. |
| Look | A close replica of the 2021+ S550 Mustang Mach 1 the owner photographed: Fighter Jet Gray, black and orange rocker stripe, dark hood and roof stripe, black five-spoke wheels, orange calipers, ducktail spoiler. **No names, badges, emblems or logos** (no "Mustang", "Mach 1", pony, Ford or Brembo marks). |
| Physics | Rigid body (`avian3d`), run only by the driver's client. |
| Authority | The server owns which cars exist and who drives each, and checks every car pose against a vehicle move budget, as `vox-core::moves` does for players. |
| Spawning | Placed by a level; anyone may drive; one driver, no passengers. |
| Model source | `vox-art` prop recipes, body and wheel separate. |
| Networking | Cars are world entities with their own wire messages (protocol 13). |

### Exception to hard constraint 1 (owner's decision)

Hard constraint 1 (`knowledge/convention/hard-constraints.md`) bans trademarked characters.
The owner chose, on 2026-11-28, a close replica of the S550's shape with every name, badge
and logo removed, knowing that the shape is the maker's trade dress and that vox.fail is
public. To keep that decision cheap to undo, the car's look lives only in its two recipes
(`source/props/car_body.json`, `car_wheel.json`); nothing else depends on the shape, so it
can be redrawn as an original design without touching code. The okf constraint concept is
to record this exception (lead, at close).

## Components

| Unit | Where | Does |
| --- | --- | --- |
| Car model | `source/props/car_body.json`, `source/props/car_wheel.json` | Prop scale (0.10 m voxels, at most 64 a side): body about 48 x 19 x 14 voxels (4.8 x 1.9 x 1.4 m); wheel separate so it can spin and steer. Built into `data/props` by `vox-props`. |
| Vehicle rules | new `crates/vox-core/src/vehicle.rs` | Engine-free. `VehicleKind` (size, seat offset, wheel positions, enter radius 2.5 m), `VehicleState` (position in blocks, rotation quaternion, steer angle, wheel spin), the vehicle move budget (sideways about 35 m/s, rise well under flying, falls fast, two seconds of slack), the empty timer (2 minutes). Validation of a state: all finite, inside the world, rotation near unit length. |
| Wire | `crates/vox-core/src/wire.rs`, `PROTOCOL` 12 -> 13 | To server: `Enter { vehicle }`, `Leave`, `VehiclePose { vehicle, state }`, `ResetCar`. To client: `Vehicles(Vec<..>)` on join, `Occupied { vehicle, driver: Option<u32> }`, `VehiclePose { vehicle, state }`, `VehicleReset { vehicle, state }`. Checked decoding; `VehiclePose` is droppable like `Pose`. |
| Level data | `data/levels/yard.json` (`vox-core::level`) | A `vehicles` list: kind `"fastback"`, spawn position, yaw. |
| Server | new `bins/vox-server/src/vehicles.rs` | Holds the cars; grants `Enter` (in reach, seat free, not already driving); checks and relays `VehiclePose`; frees the seat on `Leave` or disconnect; resets a car to its spawn after 2 minutes empty (only if no player is within 4 m of the spawn) or when it falls out of the world. |
| Client physics | new `crates/vox-world/src/vehicle/` | Driver only: a dynamic chassis with four raycast wheels (spring, damper, grip, steer); voxel colliders built for chunks within about 32 m of the car. Others: interpolate received poses (about 100 ms buffer), spin and steer wheels from the state. |
| Controls and camera | `crates/vox-world/src/input/`, `client/` | Interact to enter and leave; throttle, brake/reverse, steer, handbrake, reset car, on keyboard and gamepad; a chase camera while driving; the player hidden or seated. |

The first bead checks that an `avian3d` release supports Bevy 0.20.1 and builds for
wasm32. If none does, a hand-written raycast-wheel body in `vox-world` takes its place
behind the same interface, still driver-only. No other new dependency.

## Data flow

1. **Join.** The world sends `Vehicles`. The client spawns each car from the props.
2. **Enter.** Within the enter radius, interact sends `Enter`. The server checks reach
   against the player's last checked position, a free seat, and that the player isn't
   driving; then broadcasts `Occupied { driver: Some }`. Nothing is predicted.
3. **Drive.** The driver's car becomes a dynamic body; input drives the wheels. At 20 Hz the
   client sends `VehiclePose`. The seated player's own `Pose` follows the seat and is
   checked against the car's position, not the walking budget.
4. **Check.** Each `VehiclePose` spends the vehicle budget. A failure answers the driver
   with `VehicleReset { last_good }`: the client puts the body there with no velocity. Good
   poses are relayed by interest distance, as player poses are.
5. **Others** interpolate and animate wheels; no physics.
6. **Leave.** Interact or disconnect: `Occupied { driver: None }`. The car stays put; the
   player steps out on the driver's side at the first free cell the server checks.
7. **Portals and atlas edges** are out of scope: `Through` is refused while seated.

## Errors and edge cases

- Driver disconnects: seat freed, car left at its last good pose.
- Two `Enter`s at once: the world thread orders them; the first wins, the second gets nothing.
- Flipped or stuck: `ResetCar` sets it upright on the ground at its current x and z, at most
  once in 5 seconds, still under the budget.
- Out of the world: reset to the spawn.
- A block placed inside a parked car is allowed; the physics pushes the car out when next driven.
- Unstreamed chunks ahead: the car's speed is softly capped near unloaded chunks so it
  cannot fall through.

## Security

- Every `VehicleState` from a client is validated (finite, in bounds, unit rotation) before use.
- Only the current driver's `VehiclePose` is accepted; `Enter`, `Leave` and `ResetCar` are
  rate-limited.
- Repeated budget failures put the player out of the car.
- `--trust-moves` turns the vehicle budget off too (test and automation worlds only).
- Guests may drive, as they may walk. No new HTTP endpoints; the directory is unchanged.

## Testing

- `vox-core`: budget tests (ordinary driving passes, a teleport is refused, a ramp jump is
  allowed, a fall is allowed); wire round trips; NaN, infinite and oversized input refused.
- `vox-server`: `tests/vehicles.rs`: `Enter` contention, relay to a second client, reset
  after the empty timer, seat freed on disconnect, a failed pose answered with `VehicleReset`.
- `vox-art`: recipe golden tests and prop checks; a contact sheet for the owner to compare
  with the reference photo.
- Client: `cargo check -p vox-client --target wasm32-unknown-unknown`; a manual drive in the
  yard with `tools/dev/play-local.sh`.

## Out of scope

Passengers; several cars per player or summoning; ownership; damage; sound; driving through
portals or atlas edges; editor placement; other vehicle kinds; a general synced-entity channel.
