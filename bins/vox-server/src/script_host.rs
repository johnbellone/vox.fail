//! The host side of a trigger's call (scripting.md, "Host API" and "The call"): the `Host` trait the
//! world implements for the reads, the per-call `vox` table that `Lua::scope` lends to the script,
//! the `ev` and `ctx` tables, the check of `ctx.state` after the call, and the seeded generator
//! behind `vox.random`. Stage B8a: the reads only. The actions (`vox.blocks.set` and the rest) and
//! their judging come in B8b, so a call hands back an empty action list for now.
//!
//! Each read charges the call's points for the work it stands for (a box's cells, the entities a
//! search scans) and refuses what the design caps. Script tables are read raw (`raw_get`,
//! `pairs`), and a table with a metatable is refused, so no script code runs from a read.

#![allow(dead_code)]

use std::cell::RefCell;
use std::time::Instant;

use mlua::{Lua, Scope, Table, Value};
use vox_core::entity::EntityWhy;
use vox_core::trigger::{Action, MAX_STATE_KEYS, MAX_STATE_STR, check_params, check_state_json};
use vox_core::world::Cell;

use crate::scripting::{Failure, Instance, Outcome, Points, Vm, freeze_deep};
use crate::sim::mix;

/// Cells a call may read in all, every count added up (scripting.md, Budgets and caps).
pub(crate) const MAX_CELLS: u64 = 65_536;

/// Cells per point a `count` charges (scripting.md, Budgets and caps).
const CELLS_PER_POINT: u64 = 256;

/// Entities per point a search charges, for the entities it scanned (scripting.md, Budgets).
const ENTITIES_PER_POINT: u64 = 16;

/// Most players or props one read returns (scripting.md, Host API).
const MAX_RESULTS: usize = 64;

/// Most blocks from the centre a search reaches: `in_blocks(32.0)` (32 m), scripting.md.
const MAX_RADIUS: f64 = 128.0;

/// Largest `hi - lo` that `vox.random.int` takes (scripting.md, Host API).
const MAX_SPAN: i128 = 1 << 31;

/// The largest whole number a script may pass: 2^53, where every whole number is exact as a Luau
/// number.
const MAX_WHOLE: f64 = 9_007_199_254_740_992.0;

/// A player as a script sees one: no account id (scripting.md, The call). `at` is in blocks.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlayerInfo {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) at: [f64; 3],
}

/// A prop as a script sees one (`vox.props.get`, `vox.props.find`). `at` is in blocks.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PropInfo {
    pub(crate) id: u32,
    pub(crate) state: u8,
    pub(crate) variant: u8,
    pub(crate) channel: Option<u16>,
    pub(crate) at: [f64; 3],
}

/// What a search found, and how many entities it looked at: the search is charged by the latter.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Scan<T> {
    pub(crate) found: Vec<T>,
    pub(crate) scanned: u64,
}

/// `vox.props.find`'s filter once checked: a channel, and a sphere (centre and radius in blocks).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PropFilter {
    pub(crate) channel: Option<u16>,
    pub(crate) near: Option<([f64; 3], f64)>,
}

/// The world, as a call may read it (scripting.md, Host API). The world implements it; the
/// reads are the only way a script sees the world, and the call holds it read-only. Positions are
/// in blocks. A search returns at most what the caller caps, sorted by id by the caller.
pub(crate) trait Host {
    /// The script tick (`vox.world.tick()`).
    fn tick(&self) -> u64;
    /// The hour of the day, 0 to 24 (`vox.world.time_of_day()`).
    fn time_of_day(&self) -> f64;
    /// The name of the block at `at`, or `None` outside the world.
    fn block(&self, at: Cell) -> Option<String>;
    /// How many cells of the box `min..=max` hold the block `name`. Called only for a box with at
    /// least one cell, and after its cells are charged and capped.
    fn count(&self, min: Cell, max: Cell, name: &str) -> u64;
    /// The players inside the trigger's box (`{}` for a trigger that has no box).
    fn players_inside(&self) -> Vec<PlayerInfo>;
    /// The players within `radius` of `at`, and the players looked at.
    fn players_near(&self, at: [f64; 3], radius: f64) -> Scan<PlayerInfo>;
    /// The prop with this id, if there is one.
    fn prop(&self, id: u32) -> Option<PropInfo>;
    /// The props the filter keeps, and the props looked at.
    fn props_find(&self, filter: &PropFilter) -> Scan<PropInfo>;
}

/// What a trigger is called for (scripting.md, `ev.kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Enter,
    Leave,
    Use,
    State,
    Signal,
    Tick,
    After,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Enter => "enter",
            Kind::Leave => "leave",
            Kind::Use => "use",
            Kind::State => "state",
            Kind::Signal => "signal",
            Kind::Tick => "tick",
            Kind::After => "after",
        }
    }
}

/// `ev.arg`: a boolean, a number or a string (`vox.after`'s argument, scripting.md).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Arg {
    Bool(bool),
    Number(f64),
    Text(String),
}

/// One event a call is made for: `ev` in the script (scripting.md, The call).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Event {
    pub(crate) kind: Kind,
    pub(crate) tick: u64,
    pub(crate) player: Option<PlayerInfo>,
    pub(crate) prop: Option<u32>,
    pub(crate) state: Option<u8>,
    pub(crate) channel: Option<u16>,
    pub(crate) arg: Option<Arg>,
}

/// What one call is made from: the function to call, the trigger's name and key, its params and
/// saved state (both JSON object text), the event, and the seed's other inputs: the world's
/// `sim_seed` and the event's enqueue sequence number (scripting.md, Determinism).
#[derive(Clone, Copy)]
pub(crate) struct Input<'a> {
    pub(crate) func: &'a str,
    pub(crate) name: &'a str,
    pub(crate) key: &'a str,
    pub(crate) params: &'a str,
    pub(crate) state: &'a str,
    pub(crate) event: &'a Event,
    pub(crate) sim_seed: u32,
    pub(crate) sequence: u64,
}

/// A call that returned: the actions it asked for, which B8b judges and applies, and the state it
/// leaves, checked, as JSON text.
#[derive(Debug, PartialEq)]
pub(crate) struct Done {
    pub(crate) actions: Vec<Action>,
    pub(crate) state: String,
}

/// The seeded generator's start for a call (scripting.md, Determinism): the world's seed, a hash
/// of the trigger key, the script tick and the event's sequence number, folded through `mix` one
/// after another as `sim::roll` folds its inputs. A zero state never moves, so it becomes a fixed
/// non-zero one.
pub(crate) fn seed(sim_seed: u32, key: &str, tick: u64, sequence: u64) -> u64 {
    let mut h = mix(u64::from(sim_seed));
    h = mix(h ^ key_hash(key));
    h = mix(h ^ tick);
    h = mix(h ^ sequence);
    if h == 0 { 0x9E37_79B9_7F4A_7C15 } else { h }
}

/// A hash of a trigger key: its length, then each byte through `mix`.
fn key_hash(key: &str) -> u64 {
    let mut h = mix(key.len() as u64);
    for b in key.bytes() {
        h = mix(h ^ u64::from(b));
    }
    h
}

/// The next value of xorshift64*, the generator behind `vox.random` (scripting.md, Determinism).
fn next_u64(state: &std::cell::Cell<u64>) -> u64 {
    let mut x = state.get();
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    state.set(x);
    x.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

/// What the functions of one call share: the host, the run's points, the generator, the cells
/// read so far and the actions asked for (B8b fills them).
struct Call<'a> {
    host: &'a dyn Host,
    points: Points<'a>,
    rng: std::cell::Cell<u64>,
    cells: std::cell::Cell<u64>,
    actions: RefCell<Vec<Action>>,
}

/// Runs one call of the instance's function for `input` (scripting.md, The call), with at most
/// `budget` points and until `deadline`. The `vox` table is set for the call and removed after
/// it, on success and on failure. On success the state is read back and checked while the budget
/// is still armed.
pub(crate) fn call(
    inst: &Instance,
    vm: &Vm,
    host: &dyn Host,
    input: &Input<'_>,
    budget: u64,
    deadline: Instant,
) -> Result<(Done, Outcome), Failure> {
    let rng = seed(input.sim_seed, input.key, input.event.tick, input.sequence);
    inst.call_with(
        vm,
        input.func,
        budget,
        deadline,
        |lua, env, func, points| {
            let call = Call {
                host,
                points,
                rng: std::cell::Cell::new(rng),
                cells: std::cell::Cell::new(0),
                actions: RefCell::new(Vec::new()),
            };
            lua.scope(|scope| {
                let vox = vox_table(lua, scope, &call)?;
                let ev = event_table(lua, input.event)?;
                let (ctx, state) = ctx_table(lua, input)?;
                set_vox(env, Value::Table(vox))?;
                let out = func
                    .call::<()>((ev, ctx))
                    .and_then(|()| read_state(&state))
                    .map(|state| Done {
                        actions: call.actions.take(),
                        state,
                    });
                // The script may have failed partway: `vox` is removed either way, and the first
                // error is the one reported.
                let removed = set_vox(env, Value::Nil);
                out.and_then(|done| removed.map(|()| done))
            })
        },
    )
}

/// Sets (or removes) `vox` in the instance's environment. The environment is frozen, so its own
/// read-only flag is cleared for the write and set again, and nothing else's is touched.
fn set_vox(env: &Table, vox: Value) -> mlua::Result<()> {
    env.set_readonly(false);
    let set = env.raw_set("vox", vox);
    env.set_readonly(true);
    set
}

/// A refusal: the message names the function, so the script's error says which call failed.
fn refused(what: &str, why: &str) -> mlua::Error {
    mlua::Error::runtime(format!("{what}: {why}"))
}

/// A table argument that a script gave: refused when it has a metatable, so that no script code
/// runs from reading it (scripting.md, "Rust reads script tables raw").
fn plain(t: &Table, what: &str) -> mlua::Result<()> {
    if t.metatable().is_some() {
        return Err(refused(what, "a table with a metatable"));
    }
    Ok(())
}

/// The table in `v`, which must be a plain table.
fn table_arg(v: &Value, what: &str) -> mlua::Result<Table> {
    let Value::Table(t) = v else {
        return Err(refused(what, "expected a table"));
    };
    plain(t, what)?;
    Ok(t.clone())
}

/// A real number: a finite number, not a string.
fn real(v: &Value, what: &str) -> mlua::Result<f64> {
    let x = match v {
        Value::Number(n) => *n,
        Value::Integer(i) => *i as f64,
        _ => return Err(refused(what, "expected a number")),
    };
    if !x.is_finite() {
        return Err(refused(what, "expected a finite number"));
    }
    Ok(x)
}

/// A whole number, up to 2^53 in size.
fn whole(v: &Value, what: &str) -> mlua::Result<i64> {
    match v {
        Value::Integer(i) => Ok(*i),
        Value::Number(n) if n.is_finite() && n.fract() == 0.0 && n.abs() <= MAX_WHOLE => {
            Ok(*n as i64)
        }
        _ => Err(refused(what, "expected a whole number")),
    }
}

/// A whole number of blocks, as one axis of a `Cell`.
fn axis(v: &Value, what: &str) -> mlua::Result<i32> {
    i32::try_from(whole(v, what)?).map_err(|_| refused(what, "a whole number of blocks"))
}

/// A `Cell` from three values, each a whole number of blocks.
fn cell3(x: &Value, y: &Value, z: &Value, what: &str) -> mlua::Result<Cell> {
    Ok([axis(x, what)?, axis(y, what)?, axis(z, what)?])
}

/// A `Cell` from a script's `{ x, y, z }` table, read raw.
fn cell_arg(v: &Value, what: &str) -> mlua::Result<Cell> {
    let t = table_arg(v, what)?;
    cell3(
        &t.raw_get::<Value>("x")?,
        &t.raw_get::<Value>("y")?,
        &t.raw_get::<Value>("z")?,
        what,
    )
}

/// A `Vec3` from a script's `{ x, y, z }` table, read raw, as finite numbers.
fn vec3_arg(v: &Value, what: &str) -> mlua::Result<[f64; 3]> {
    let t = table_arg(v, what)?;
    Ok([
        real(&t.raw_get::<Value>("x")?, what)?,
        real(&t.raw_get::<Value>("y")?, what)?,
        real(&t.raw_get::<Value>("z")?, what)?,
    ])
}

/// A search radius in blocks: from 0 to `MAX_RADIUS`.
fn radius_arg(v: &Value, what: &str) -> mlua::Result<f64> {
    let r = real(v, what)?;
    if !(0.0..=MAX_RADIUS).contains(&r) {
        return Err(refused(what, "a radius from 0 to 128 blocks"));
    }
    Ok(r)
}

/// An id: a whole number from 0 to 2^32 - 1.
fn id_arg(v: &Value, what: &str) -> mlua::Result<u32> {
    u32::try_from(whole(v, what)?).map_err(|_| refused(what, "an id from 0 to 4294967295"))
}

/// A channel: a whole number from 0 to 65535.
fn channel_arg(v: &Value, what: &str) -> mlua::Result<u16> {
    u16::try_from(whole(v, what)?).map_err(|_| refused(what, "a channel from 0 to 65535"))
}

/// A string argument, read as text.
fn name_arg(v: &Value, what: &str) -> mlua::Result<String> {
    let Value::String(s) = v else {
        return Err(refused(what, "expected a string"));
    };
    let text = s
        .to_str()
        .map_err(|_| refused(what, "expected a UTF-8 string"))?;
    Ok(String::from(&*text))
}

/// The number of cells in the box `lo..=hi`, or `None` when it is empty (on some axis `hi` is
/// below `lo`). The product saturates: a box that big is refused by the cap anyway.
fn box_cells(lo: Cell, hi: Cell) -> Option<u64> {
    let mut n: u64 = 1;
    for (l, h) in lo.iter().zip(hi.iter()) {
        if h < l {
            return None;
        }
        let span = (i64::from(*h) - i64::from(*l) + 1) as u64;
        n = n.saturating_mul(span);
    }
    Some(n)
}

/// The `vox` table for one call: its functions are made in `scope`, so they expire when the
/// scope ends (a kept reference fails on the next call). It is frozen as it is made.
fn vox_table<'s, 'e: 's>(
    lua: &Lua,
    scope: &'s Scope<'s, 'e>,
    call: &'e Call<'e>,
) -> mlua::Result<Table> {
    let vox = lua.create_table()?;
    vox.raw_set("blocks", blocks_table(lua, scope, call)?)?;
    vox.raw_set("players", players_table(lua, scope, call)?)?;
    vox.raw_set("props", props_table(lua, scope, call)?)?;
    vox.raw_set("world", world_table(lua, scope, call)?)?;
    vox.raw_set("random", random_table(lua, scope, call)?)?;
    freeze_deep(&vox)?;
    Ok(vox)
}

/// `vox.blocks`: `get` and `count`.
fn blocks_table<'s, 'e: 's>(
    lua: &Lua,
    scope: &'s Scope<'s, 'e>,
    call: &'e Call<'e>,
) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    let get = scope.create_function(move |lua: &Lua, (x, y, z): (Value, Value, Value)| {
        let at = cell3(&x, &y, &z, "vox.blocks.get")?;
        match call.host.block(at) {
            Some(name) => Ok(Value::String(lua.create_string(&name)?)),
            None => Ok(Value::Nil),
        }
    })?;
    t.raw_set("get", get)?;
    let count =
        scope.create_function(move |_: &Lua, (min, max, name): (Value, Value, Value)| {
            let what = "vox.blocks.count";
            let lo = cell_arg(&min, what)?;
            let hi = cell_arg(&max, what)?;
            let name = name_arg(&name, what)?;
            // An empty box holds no cells and does no work.
            let Some(cells) = box_cells(lo, hi) else {
                return Ok(0.0);
            };
            // The cap is checked before the work and its charge, so a refused count does not run.
            let read = call.cells.get().saturating_add(cells);
            if read > MAX_CELLS {
                return Err(refused(what, "more than 65,536 cells read in one call"));
            }
            call.cells.set(read);
            call.points.charge(cells / CELLS_PER_POINT)?;
            Ok(call.host.count(lo, hi, &name) as f64)
        })?;
    t.raw_set("count", count)?;
    Ok(t)
}

/// `vox.players`: `inside` and `near`.
fn players_table<'s, 'e: 's>(
    lua: &Lua,
    scope: &'s Scope<'s, 'e>,
    call: &'e Call<'e>,
) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    let inside = scope
        .create_function(move |lua: &Lua, _: ()| players_out(lua, call.host.players_inside()))?;
    t.raw_set("inside", inside)?;
    let near = scope.create_function(
        move |lua: &Lua, (x, y, z, r): (Value, Value, Value, Value)| {
            let what = "vox.players.near";
            let at = [real(&x, what)?, real(&y, what)?, real(&z, what)?];
            let r = radius_arg(&r, what)?;
            let scan = call.host.players_near(at, r);
            call.points.charge(scan.scanned / ENTITIES_PER_POINT)?;
            players_out(lua, scan.found)
        },
    )?;
    t.raw_set("near", near)?;
    Ok(t)
}

/// `vox.props`: `get` and `find`.
fn props_table<'s, 'e: 's>(
    lua: &Lua,
    scope: &'s Scope<'s, 'e>,
    call: &'e Call<'e>,
) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    let get = scope.create_function(move |lua: &Lua, id: Value| {
        let id = id_arg(&id, "vox.props.get")?;
        match call.host.prop(id) {
            Some(p) => Ok(Value::Table(prop_table(lua, &p)?)),
            None => Ok(Value::Nil),
        }
    })?;
    t.raw_set("get", get)?;
    let find = scope.create_function(move |lua: &Lua, f: Value| {
        let what = "vox.props.find";
        let f = table_arg(&f, what)?;
        let channel = match f.raw_get::<Value>("channel")? {
            Value::Nil => None,
            v => Some(channel_arg(&v, what)?),
        };
        let near = match f.raw_get::<Value>("near")? {
            Value::Nil => None,
            v => Some(vec3_arg(&v, what)?),
        };
        let radius = match f.raw_get::<Value>("radius")? {
            Value::Nil => None,
            v => Some(radius_arg(&v, what)?),
        };
        // A sphere needs both its centre and its radius; the search is never unbounded.
        let near = match (near, radius) {
            (None, None) => None,
            (Some(at), Some(r)) => Some((at, r)),
            (Some(_), None) => return Err(refused(what, "near needs a radius")),
            (None, Some(_)) => return Err(refused(what, "a radius needs near")),
        };
        let scan = call.host.props_find(&PropFilter { channel, near });
        call.points.charge(scan.scanned / ENTITIES_PER_POINT)?;
        props_out(lua, scan.found)
    })?;
    t.raw_set("find", find)?;
    Ok(t)
}

/// `vox.world`: `tick` and `time_of_day`.
fn world_table<'s, 'e: 's>(
    lua: &Lua,
    scope: &'s Scope<'s, 'e>,
    call: &'e Call<'e>,
) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    let tick = scope.create_function(move |_: &Lua, _: ()| Ok(call.host.tick() as f64))?;
    t.raw_set("tick", tick)?;
    let time = scope.create_function(move |_: &Lua, _: ()| Ok(call.host.time_of_day()))?;
    t.raw_set("time_of_day", time)?;
    Ok(t)
}

/// `vox.random`: `float` and `int`, from the call's seeded generator.
fn random_table<'s, 'e: 's>(
    lua: &Lua,
    scope: &'s Scope<'s, 'e>,
    call: &'e Call<'e>,
) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    let float = scope.create_function(move |_: &Lua, _: ()| {
        // The top 53 bits, scaled into [0, 1).
        let bits = next_u64(&call.rng) >> 11;
        Ok(bits as f64 / MAX_WHOLE)
    })?;
    t.raw_set("float", float)?;
    let int = scope.create_function(move |_: &Lua, (lo, hi): (Value, Value)| {
        let what = "vox.random.int";
        let lo = whole(&lo, what)?;
        let hi = whole(&hi, what)?;
        if hi < lo {
            return Err(refused(what, "hi is below lo"));
        }
        // Both ends count, as Luau's `math.random(lo, hi)` does.
        let span = i128::from(hi) - i128::from(lo);
        if span > MAX_SPAN {
            return Err(refused(what, "hi - lo is more than 2^31"));
        }
        let n = span as u64 + 1;
        let offset = (next_u64(&call.rng) % n) as i64;
        Ok((lo + offset) as f64)
    })?;
    t.raw_set("int", int)?;
    Ok(t)
}

/// A player's table: `{ id, name, x, y, z }`, with no account id (scripting.md, The call).
fn player_table(lua: &Lua, p: &PlayerInfo) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.raw_set("id", f64::from(p.id))?;
    t.raw_set("name", lua.create_string(&p.name)?)?;
    t.raw_set("x", p.at[0])?;
    t.raw_set("y", p.at[1])?;
    t.raw_set("z", p.at[2])?;
    Ok(t)
}

/// A prop's table: `{ id, state, variant, channel?, x, y, z }` (`vox.props.get`).
fn prop_table(lua: &Lua, p: &PropInfo) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.raw_set("id", f64::from(p.id))?;
    t.raw_set("state", f64::from(p.state))?;
    t.raw_set("variant", f64::from(p.variant))?;
    if let Some(c) = p.channel {
        t.raw_set("channel", f64::from(c))?;
    }
    t.raw_set("x", p.at[0])?;
    t.raw_set("y", p.at[1])?;
    t.raw_set("z", p.at[2])?;
    Ok(t)
}

/// A list of players, sorted by id and cut to `MAX_RESULTS`, as an array table. The sort makes
/// the answer the same whatever order the host gave them in.
fn players_out(lua: &Lua, mut found: Vec<PlayerInfo>) -> mlua::Result<Table> {
    found.sort_by_key(|p| p.id);
    found.truncate(MAX_RESULTS);
    let out = lua.create_table()?;
    for (i, p) in found.iter().enumerate() {
        out.raw_set(i + 1, player_table(lua, p)?)?;
    }
    Ok(out)
}

/// A list of props, sorted by id and cut to `MAX_RESULTS`, as an array table.
fn props_out(lua: &Lua, mut found: Vec<PropInfo>) -> mlua::Result<Table> {
    found.sort_by_key(|p| p.id);
    found.truncate(MAX_RESULTS);
    let out = lua.create_table()?;
    for (i, p) in found.iter().enumerate() {
        out.raw_set(i + 1, prop_table(lua, p)?)?;
    }
    Ok(out)
}

/// The `ev` table: `{ kind, tick, player?, prop?, state?, channel?, arg? }`, frozen.
fn event_table(lua: &Lua, e: &Event) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.raw_set("kind", e.kind.as_str())?;
    t.raw_set("tick", e.tick as f64)?;
    if let Some(p) = &e.player {
        t.raw_set("player", player_table(lua, p)?)?;
    }
    if let Some(p) = e.prop {
        t.raw_set("prop", f64::from(p))?;
    }
    if let Some(s) = e.state {
        t.raw_set("state", f64::from(s))?;
    }
    if let Some(c) = e.channel {
        t.raw_set("channel", f64::from(c))?;
    }
    match &e.arg {
        None => {}
        Some(Arg::Bool(b)) => t.raw_set("arg", *b)?,
        Some(Arg::Number(n)) => t.raw_set("arg", *n)?,
        Some(Arg::Text(s)) => t.raw_set("arg", lua.create_string(s)?)?,
    }
    freeze_deep(&t)?;
    Ok(t)
}

/// The `ctx` table: `{ trigger, params (frozen), state }`, with `ctx` itself frozen and `state`
/// left writable. Returns `ctx` and `state`. The params and the state are checked first; the
/// state is copied from its saved JSON.
fn ctx_table(lua: &Lua, input: &Input<'_>) -> mlua::Result<(Table, Table)> {
    check_params(input.params).map_err(|why| match why {
        EntityWhy::TooBig => refused("ctx.params", "over 4 KiB or nested too deep"),
        _ => refused("ctx.params", "not a JSON object"),
    })?;
    let params_json: serde_json::Value =
        serde_json::from_str(input.params).map_err(|_| refused("ctx.params", "not JSON"))?;
    let params = json_value(lua, &params_json)?;
    let Value::Table(params) = params else {
        return Err(refused("ctx.params", "not a JSON object"));
    };
    freeze_deep(&params)?;

    check_state_json(input.state).map_err(|why| match why {
        EntityWhy::TooBig => refused("ctx.state", "over 4 KiB or 32 keys"),
        _ => refused(
            "ctx.state",
            "not a flat table of names to numbers, booleans and strings",
        ),
    })?;
    let state_json: serde_json::Value =
        serde_json::from_str(input.state).map_err(|_| refused("ctx.state", "not JSON"))?;
    let state = lua.create_table()?;
    if let serde_json::Value::Object(map) = &state_json {
        for (k, v) in map {
            state.raw_set(k.as_str(), json_value(lua, v)?)?;
        }
    }

    let ctx = lua.create_table()?;
    ctx.raw_set("trigger", lua.create_string(input.name)?)?;
    ctx.raw_set("params", params)?;
    ctx.raw_set("state", state.clone())?;
    // Only `ctx` itself: its `state` stays writable, and nothing else is frozen with it.
    ctx.set_readonly(true);
    Ok((ctx, state))
}

/// A JSON value as a Luau value: objects and arrays as tables (arrays from 1), `null` as nil.
fn json_value(lua: &Lua, v: &serde_json::Value) -> mlua::Result<Value> {
    Ok(match v {
        serde_json::Value::Null => Value::Nil,
        serde_json::Value::Bool(b) => Value::Boolean(*b),
        serde_json::Value::Number(n) => Value::Number(n.as_f64().unwrap_or(0.0)),
        serde_json::Value::String(s) => Value::String(lua.create_string(s)?),
        serde_json::Value::Array(items) => {
            let t = lua.create_table()?;
            for (i, item) in items.iter().enumerate() {
                t.raw_set(i + 1, json_value(lua, item)?)?;
            }
            Value::Table(t)
        }
        serde_json::Value::Object(map) => {
            let t = lua.create_table()?;
            for (k, item) in map {
                t.raw_set(k.as_str(), json_value(lua, item)?)?;
            }
            Value::Table(t)
        }
    })
}

/// Reads `ctx.state` back, raw, into checked JSON text (scripting.md, The call). A table with a
/// metatable, a nested table, a non-string key or a value that is not a number, boolean or string
/// is refused, and so is anything `check_state_json` refuses. At most 33 keys are read: the 33rd
/// is the refusal, so a huge state costs no more than the cap.
fn read_state(state: &Table) -> mlua::Result<String> {
    plain(state, "ctx.state")?;
    let mut map = serde_json::Map::new();
    for pair in state.pairs::<Value, Value>() {
        let (key, value) = pair?;
        if map.len() >= MAX_STATE_KEYS {
            return Err(refused("ctx.state", "over 32 keys"));
        }
        let Value::String(key) = key else {
            return Err(refused("ctx.state", "a key that is not a name"));
        };
        let key = key
            .to_str()
            .map(|text| String::from(&*text))
            .map_err(|_| refused("ctx.state", "a key that is not a name"))?;
        let value = match value {
            Value::Boolean(b) => serde_json::Value::Bool(b),
            Value::Integer(i) => serde_json::Value::from(i),
            // A whole number is saved as an integer, so `3` is not kept as `3.0`.
            Value::Number(n) if n.is_finite() && n.fract() == 0.0 && n.abs() < MAX_WHOLE => {
                serde_json::Value::from(n as i64)
            }
            Value::Number(n) => match serde_json::Number::from_f64(n) {
                Some(n) => serde_json::Value::Number(n),
                None => return Err(refused("ctx.state", "a number that is not finite")),
            },
            Value::String(s) => {
                let text = s
                    .to_str()
                    .map_err(|_| refused("ctx.state", "a string that is not UTF-8"))?;
                if text.len() > MAX_STATE_STR {
                    return Err(refused("ctx.state", "a string over 256 bytes"));
                }
                serde_json::Value::String(String::from(&*text))
            }
            _ => {
                return Err(refused(
                    "ctx.state",
                    "a value that is not a number, boolean or string",
                ));
            }
        };
        map.insert(key, value);
    }
    let json = serde_json::Value::Object(map).to_string();
    check_state_json(&json).map_err(|why| match why {
        EntityWhy::TooBig => refused("ctx.state", "over 4 KiB"),
        _ => refused("ctx.state", "a name that is not a Luau name"),
    })?;
    Ok(json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripting::{FailureKind, WORLD_MEMORY};
    use std::collections::HashMap;
    use std::time::Duration;

    const BUDGET: u64 = 1_000_000;

    /// A host with what the tests need: blocks by cell, players, props and their scan sizes.
    #[derive(Default)]
    struct FakeHost {
        tick: u64,
        time: f64,
        blocks: HashMap<Cell, String>,
        players: Vec<PlayerInfo>,
        props: Vec<PropInfo>,
        scanned: u64,
    }

    fn in_box(at: Cell, lo: Cell, hi: Cell) -> bool {
        at.iter()
            .zip(lo.iter().zip(hi.iter()))
            .all(|(a, (l, h))| a >= l && a <= h)
    }

    fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
        a.iter().zip(b.iter()).map(|(x, y)| (x - y) * (x - y)).sum()
    }

    impl Host for FakeHost {
        fn tick(&self) -> u64 {
            self.tick
        }
        fn time_of_day(&self) -> f64 {
            self.time
        }
        fn block(&self, at: Cell) -> Option<String> {
            self.blocks.get(&at).cloned()
        }
        fn count(&self, min: Cell, max: Cell, name: &str) -> u64 {
            self.blocks
                .iter()
                .filter(|(at, n)| in_box(**at, min, max) && n.as_str() == name)
                .count() as u64
        }
        fn players_inside(&self) -> Vec<PlayerInfo> {
            self.players.clone()
        }
        fn players_near(&self, at: [f64; 3], radius: f64) -> Scan<PlayerInfo> {
            let found = self
                .players
                .iter()
                .filter(|p| dist2(p.at, at) <= radius * radius)
                .cloned()
                .collect();
            Scan {
                found,
                scanned: self.scanned,
            }
        }
        fn prop(&self, id: u32) -> Option<PropInfo> {
            self.props.iter().find(|p| p.id == id).cloned()
        }
        fn props_find(&self, filter: &PropFilter) -> Scan<PropInfo> {
            let found = self
                .props
                .iter()
                .filter(|p| filter.channel.is_none_or(|c| p.channel == Some(c)))
                .filter(|p| filter.near.is_none_or(|(at, r)| dist2(p.at, at) <= r * r))
                .cloned()
                .collect();
            Scan {
                found,
                scanned: self.scanned,
            }
        }
    }

    fn far() -> Instant {
        Instant::now() + Duration::from_secs(3600)
    }

    /// Loads `source` as its own instance (its text is its hash).
    fn load(vm: &Vm, source: &str) -> Instance {
        let stand_in = vm.lua().create_table().expect("the stand-in");
        Instance::load(vm, source, source, BUDGET, far(), &stand_in)
            .expect("the script loads")
            .0
    }

    fn event(kind: Kind, tick: u64) -> Event {
        Event {
            kind,
            tick,
            player: None,
            prop: None,
            state: None,
            channel: None,
            arg: None,
        }
    }

    /// Calls `func` of `inst` with `state` and `event`, under `budget` points.
    fn run(
        vm: &Vm,
        inst: &Instance,
        host: &dyn Host,
        func: &str,
        state: &str,
        ev: &Event,
        budget: u64,
    ) -> Result<(Done, Outcome), Failure> {
        let input = Input {
            func,
            name: "trigger one",
            key: "key-1",
            params: r#"{"door":"north","n":3,"list":[1,"a"]}"#,
            state,
            event: ev,
            sim_seed: 7,
            sequence: 11,
        };
        call(inst, vm, host, &input, budget, far())
    }

    /// The call's result when it must succeed.
    fn ok(vm: &Vm, inst: &Instance, host: &dyn Host, func: &str, state: &str) -> Done {
        run(vm, inst, host, func, state, &event(Kind::Tick, 5), BUDGET)
            .expect("the call succeeds")
            .0
    }

    /// The text of a call's failure.
    fn fails(vm: &Vm, inst: &Instance, host: &dyn Host, func: &str, state: &str) -> String {
        run(vm, inst, host, func, state, &event(Kind::Tick, 5), BUDGET)
            .expect_err("the call fails")
            .to_string()
    }

    fn state_of(done: &Done) -> serde_json::Value {
        serde_json::from_str(&done.state).expect("the state is JSON")
    }

    fn fake_vm() -> Vm {
        Vm::new(WORLD_MEMORY).expect("a VM")
    }

    #[test]
    fn script_host_block_get_reads_the_world() {
        let vm = fake_vm();
        let mut host = FakeHost::default();
        host.blocks.insert([1, 2, 3], "stone".to_owned());
        let inst = load(
            &vm,
            "function f(ev, ctx)\n\
             ctx.state.a = vox.blocks.get(1, 2, 3)\n\
             ctx.state.b = vox.blocks.get(9, 9, 9) == nil\n\
             end",
        );
        let done = ok(&vm, &inst, &host, "f", "{}");
        assert_eq!(
            state_of(&done),
            serde_json::json!({"a": "stone", "b": true})
        );
    }

    #[test]
    fn script_host_block_get_refuses_fractions() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(&vm, "function f(ev, ctx) vox.blocks.get(1.5, 0, 0) end");
        assert!(fails(&vm, &inst, &host, "f", "{}").contains("vox.blocks.get"));
    }

    #[test]
    fn script_host_count_reads_the_box_and_charges_cells() {
        let vm = fake_vm();
        let mut host = FakeHost::default();
        host.blocks.insert([0, 0, 0], "gold".to_owned());
        host.blocks.insert([3, 0, 0], "gold".to_owned());
        host.blocks.insert([9, 0, 0], "gold".to_owned());
        let inst = load(
            &vm,
            "function f(ev, ctx)\n\
             ctx.state.n = vox.blocks.count({x=0,y=0,z=0}, {x=3,y=0,z=0}, \"gold\")\n\
             end",
        );
        let done = ok(&vm, &inst, &host, "f", "{}");
        assert_eq!(state_of(&done)["n"], 2);
    }

    #[test]
    fn script_host_count_charges_one_point_per_256_cells() {
        let vm = fake_vm();
        let host = FakeHost::default();
        // A 64 x 64 x 16 box is 65,536 cells: 256 points, the most a call may read.
        let inst = load(
            &vm,
            "function f(ev, ctx)\n\
             vox.blocks.count({x=0,y=0,z=0}, {x=63,y=63,z=15}, \"gold\")\n\
             end",
        );
        let (_, out) = run(&vm, &inst, &host, "f", "{}", &event(Kind::Tick, 1), BUDGET)
            .expect("65,536 cells are allowed");
        assert!(out.points >= 256, "charged {} points", out.points);
        // The same box with a 64-point budget is an overrun: the charge is made before the work.
        let err = run(&vm, &inst, &host, "f", "{}", &event(Kind::Tick, 1), 64)
            .expect_err("the budget is too small");
        assert_eq!(err.kind, FailureKind::Overrun);
    }

    #[test]
    fn script_host_count_caps_cells_per_call() {
        let vm = fake_vm();
        let host = FakeHost::default();
        // Two boxes of 40,000 cells each: the second is over the 65,536 a call may read.
        let inst = load(
            &vm,
            "function f(ev, ctx)\n\
             vox.blocks.count({x=0,y=0,z=0}, {x=99,y=99,z=3}, \"a\")\n\
             vox.blocks.count({x=0,y=0,z=0}, {x=99,y=99,z=3}, \"a\")\n\
             end",
        );
        let msg = fails(&vm, &inst, &host, "f", "{}");
        assert!(msg.contains("65,536"), "{msg}");
    }

    #[test]
    fn script_host_count_of_an_empty_box_is_zero() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(
            &vm,
            "function f(ev, ctx)\n\
             ctx.state.n = vox.blocks.count({x=5,y=0,z=0}, {x=0,y=0,z=0}, \"a\")\n\
             end",
        );
        let done = ok(&vm, &inst, &host, "f", "{}");
        assert_eq!(state_of(&done)["n"], 0);
    }

    #[test]
    fn script_host_players_inside_and_near_read_players() {
        let vm = fake_vm();
        let host = FakeHost {
            players: vec![
                PlayerInfo {
                    id: 9,
                    name: "Ann".to_owned(),
                    at: [1.0, 0.0, 0.0],
                },
                PlayerInfo {
                    id: 2,
                    name: "Bo".to_owned(),
                    at: [0.0, 0.0, 0.0],
                },
                PlayerInfo {
                    id: 5,
                    name: "Cy".to_owned(),
                    at: [100.0, 0.0, 0.0],
                },
            ],
            ..FakeHost::default()
        };
        let inst = load(
            &vm,
            "function f(ev, ctx)\n\
             local inside = vox.players.inside()\n\
             ctx.state.inside = #inside\n\
             ctx.state.first = inside[1].name\n\
             local near = vox.players.near(0, 0, 0, 5)\n\
             ctx.state.near = #near\n\
             ctx.state.id = near[1].id\n\
             ctx.state.nofrom = near[2].name\n\
             end",
        );
        let done = ok(&vm, &inst, &host, "f", "{}");
        let s = state_of(&done);
        assert_eq!(s["inside"], 3);
        assert_eq!(s["first"], "Bo");
        assert_eq!(s["near"], 2);
        assert_eq!(s["id"], 2);
        assert_eq!(s["nofrom"], "Ann");
    }

    #[test]
    fn script_host_players_near_refuses_a_radius_over_128() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(
            &vm,
            "function f(ev, ctx) vox.players.near(0, 0, 0, 129) end",
        );
        assert!(fails(&vm, &inst, &host, "f", "{}").contains("radius"));
    }

    #[test]
    fn script_host_players_near_charges_the_scan() {
        let vm = fake_vm();
        // 1,600 entities scanned is 100 points: more than a 50-point budget.
        let host = FakeHost {
            scanned: 1600,
            ..FakeHost::default()
        };
        let inst = load(&vm, "function f(ev, ctx) vox.players.near(0, 0, 0, 4) end");
        let err = run(&vm, &inst, &host, "f", "{}", &event(Kind::Tick, 1), 50)
            .expect_err("the scan is over budget");
        assert_eq!(err.kind, FailureKind::Overrun);
    }

    #[test]
    fn script_host_props_get_and_find_read_props() {
        let vm = fake_vm();
        let host = FakeHost {
            props: vec![
                PropInfo {
                    id: 4,
                    state: 1,
                    variant: 2,
                    channel: Some(7),
                    at: [0.0, 1.0, 0.0],
                },
                PropInfo {
                    id: 1,
                    state: 0,
                    variant: 0,
                    channel: None,
                    at: [50.0, 0.0, 0.0],
                },
                PropInfo {
                    id: 3,
                    state: 2,
                    variant: 0,
                    channel: Some(7),
                    at: [2.0, 0.0, 0.0],
                },
            ],
            ..FakeHost::default()
        };
        let inst = load(
            &vm,
            "function f(ev, ctx)\n\
             local p = vox.props.get(4)\n\
             ctx.state.state = p.state\n\
             ctx.state.channel = p.channel\n\
             ctx.state.missing = vox.props.get(99) == nil\n\
             local found = vox.props.find({channel = 7})\n\
             ctx.state.found = #found\n\
             ctx.state.first = found[1].id\n\
             local near = vox.props.find({near = {x=0,y=0,z=0}, radius = 4})\n\
             ctx.state.near = #near\n\
             end",
        );
        let done = ok(&vm, &inst, &host, "f", "{}");
        let s = state_of(&done);
        assert_eq!(s["state"], 1);
        assert_eq!(s["channel"], 7);
        assert_eq!(s["missing"], true);
        assert_eq!(s["found"], 2);
        assert_eq!(s["first"], 3);
        assert_eq!(s["near"], 2);
    }

    #[test]
    fn script_host_props_find_needs_near_and_radius_together() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(
            &vm,
            "function f(ev, ctx) vox.props.find({near = {x=0,y=0,z=0}}) end",
        );
        assert!(fails(&vm, &inst, &host, "f", "{}").contains("needs a radius"));
        let inst = load(&vm, "function g(ev, ctx) vox.props.find({radius = 4}) end");
        assert!(fails(&vm, &inst, &host, "g", "{}").contains("needs near"));
    }

    #[test]
    fn script_host_props_find_charges_the_scan() {
        let vm = fake_vm();
        // 3,200 entities scanned is 200 points.
        let host = FakeHost {
            scanned: 3200,
            ..FakeHost::default()
        };
        let inst = load(&vm, "function f(ev, ctx) vox.props.find({channel = 1}) end");
        let err = run(&vm, &inst, &host, "f", "{}", &event(Kind::Tick, 1), 100)
            .expect_err("the scan is over budget");
        assert_eq!(err.kind, FailureKind::Overrun);
    }

    #[test]
    fn script_host_world_reads_tick_and_time() {
        let vm = fake_vm();
        let host = FakeHost {
            tick: 42,
            time: 15.5,
            ..FakeHost::default()
        };
        let inst = load(
            &vm,
            "function f(ev, ctx)\n\
             ctx.state.tick = vox.world.tick()\n\
             ctx.state.time = vox.world.time_of_day()\n\
             end",
        );
        let done = ok(&vm, &inst, &host, "f", "{}");
        assert_eq!(
            state_of(&done),
            serde_json::json!({"tick": 42, "time": 15.5})
        );
    }

    #[test]
    fn script_host_random_is_deterministic_for_the_same_inputs() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(
            &vm,
            "function f(ev, ctx)\n\
             ctx.state.a = vox.random.int(0, 1000000000)\n\
             ctx.state.b = vox.random.int(0, 1000000000)\n\
             end",
        );
        let first = ok(&vm, &inst, &host, "f", "{}");
        let second = ok(&vm, &inst, &host, "f", "{}");
        assert_eq!(first.state, second.state);
    }

    #[test]
    fn script_host_random_differs_across_ticks() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(
            &vm,
            "function f(ev, ctx) ctx.state.a = vox.random.int(0, 1000000000) end",
        );
        let a = run(&vm, &inst, &host, "f", "{}", &event(Kind::Tick, 5), BUDGET)
            .expect("tick 5")
            .0;
        let b = run(&vm, &inst, &host, "f", "{}", &event(Kind::Tick, 6), BUDGET)
            .expect("tick 6")
            .0;
        assert_ne!(a.state, b.state);
    }

    #[test]
    fn script_host_seed_folds_each_input() {
        let base = seed(7, "key", 5, 11);
        assert_eq!(base, seed(7, "key", 5, 11));
        assert_ne!(base, seed(8, "key", 5, 11));
        assert_ne!(base, seed(7, "kex", 5, 11));
        assert_ne!(base, seed(7, "key", 6, 11));
        assert_ne!(base, seed(7, "key", 5, 12));
        assert_ne!(seed(0, "", 0, 0), 0);
    }

    #[test]
    fn script_host_random_float_is_in_the_unit_interval() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(
            &vm,
            "function f(ev, ctx) ctx.state.x = vox.random.float() end",
        );
        for tick in 0..20 {
            let (done, _) = run(
                &vm,
                &inst,
                &host,
                "f",
                "{}",
                &event(Kind::Tick, tick),
                BUDGET,
            )
            .expect("the call succeeds");
            let x = state_of(&done)["x"].as_f64().expect("a number");
            assert!((0.0..1.0).contains(&x), "{x}");
        }
    }

    #[test]
    fn script_host_random_int_is_inclusive_and_refuses_a_wide_span() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(
            &vm,
            "function f(ev, ctx)\n\
             ctx.state.same = vox.random.int(5, 5)\n\
             end",
        );
        let done = ok(&vm, &inst, &host, "f", "{}");
        assert_eq!(state_of(&done)["same"], 5);
        let inst = load(&vm, "function g(ev, ctx) vox.random.int(2, 1) end");
        assert!(fails(&vm, &inst, &host, "g", "{}").contains("hi is below lo"));
        let inst = load(&vm, "function h(ev, ctx) vox.random.int(0, 2147483649) end");
        assert!(fails(&vm, &inst, &host, "h", "{}").contains("2^31"));
    }

    #[test]
    fn script_host_vox_is_gone_after_the_call() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(&vm, "function f(ev, ctx) ctx.state.n = 1 end");
        ok(&vm, &inst, &host, "f", "{}");
        assert!(inst.env().raw_get::<Value>("vox").expect("a read").is_nil());
        assert!(inst.env().is_readonly(), "the environment is frozen again");
        // A call that fails removes it as well.
        let bad = load(
            &vm,
            "function g(ev, ctx) vox.blocks.get(0, 0, 0) error('no') end",
        );
        assert!(fails(&vm, &bad, &host, "g", "{}").contains("no"));
        assert!(bad.env().raw_get::<Value>("vox").expect("a read").is_nil());
    }

    #[test]
    fn script_host_vox_is_read_only_during_a_call() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(&vm, "function f(ev, ctx) vox.blocks.get = nil end");
        let msg = fails(&vm, &inst, &host, "f", "{}");
        assert!(msg.contains("readonly"), "{msg}");
    }

    #[test]
    fn script_host_scoped_functions_expire() {
        let vm = fake_vm();
        let mut host = FakeHost::default();
        host.blocks.insert([0, 0, 0], "stone".to_owned());
        let inst = load(
            &vm,
            "local kept\n\
             function grab(ev, ctx) kept = vox.blocks.get end\n\
             function read_later(ev, ctx) ctx.state.v = kept(0, 0, 0) end",
        );
        ok(&vm, &inst, &host, "grab", "{}");
        // The reference kept from an earlier call is dead: an error, not a read of the world.
        assert!(!fails(&vm, &inst, &host, "read_later", "{}").is_empty());
    }

    #[test]
    fn script_host_ev_and_ctx_carry_the_call() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(
            &vm,
            "function f(ev, ctx)\n\
             ctx.state.kind = ev.kind\n\
             ctx.state.name = ctx.trigger\n\
             ctx.state.who = ev.player.name\n\
             ctx.state.door = ctx.params.door\n\
             ctx.state.second = ctx.params.list[2]\n\
             ctx.state.ch = ev.channel\n\
             end",
        );
        let mut ev = event(Kind::Enter, 3);
        ev.player = Some(PlayerInfo {
            id: 1,
            name: "Ann".to_owned(),
            at: [0.0; 3],
        });
        ev.channel = Some(4);
        let (done, _) = run(&vm, &inst, &host, "f", "{}", &ev, BUDGET).expect("the call succeeds");
        assert_eq!(
            state_of(&done),
            serde_json::json!({
                "kind": "enter",
                "name": "trigger one",
                "who": "Ann",
                "door": "north",
                "second": "a",
                "ch": 4
            })
        );
    }

    #[test]
    fn script_host_params_are_frozen() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(&vm, "function f(ev, ctx) ctx.params.door = 'south' end");
        assert!(!fails(&vm, &inst, &host, "f", "{}").is_empty());
        let inst = load(&vm, "function g(ev, ctx) ctx.params.list[1] = 0 end");
        assert!(!fails(&vm, &inst, &host, "g", "{}").is_empty());
    }

    #[test]
    fn script_host_state_round_trips() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(
            &vm,
            "function f(ev, ctx)\n\
             ctx.state.n = ctx.state.n + 1\n\
             ctx.state.on = true\n\
             end",
        );
        let done = ok(&vm, &inst, &host, "f", r#"{"n":1,"s":"x"}"#);
        assert_eq!(
            state_of(&done),
            serde_json::json!({"n": 2, "s": "x", "on": true})
        );
        // The saved text is the checked text, and it reads back the same way next time.
        let again = ok(&vm, &inst, &host, "f", &done.state);
        assert_eq!(state_of(&again)["n"], 3);
    }

    #[test]
    fn script_host_state_refuses_a_nested_table() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(&vm, "function f(ev, ctx) ctx.state.t = {1} end");
        assert!(fails(&vm, &inst, &host, "f", "{}").contains("ctx.state"));
    }

    #[test]
    fn script_host_state_refuses_a_metatable() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(
            &vm,
            "function f(ev, ctx) setmetatable(ctx.state, {__index = function() return 1 end}) end",
        );
        assert!(fails(&vm, &inst, &host, "f", "{}").contains("metatable"));
    }

    #[test]
    fn script_host_state_refuses_too_many_keys() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(
            &vm,
            "function f(ev, ctx)\n\
             for i = 1, 33 do ctx.state['k' .. i] = i end\n\
             end",
        );
        assert!(fails(&vm, &inst, &host, "f", "{}").contains("32 keys"));
    }

    #[test]
    fn script_host_state_refuses_a_long_string() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(
            &vm,
            "function f(ev, ctx) ctx.state.s = string.rep('a', 300) end",
        );
        assert!(fails(&vm, &inst, &host, "f", "{}").contains("256"));
    }

    #[test]
    fn script_host_state_refuses_a_bad_name() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(&vm, "function f(ev, ctx) ctx.state['2x'] = 1 end");
        assert!(fails(&vm, &inst, &host, "f", "{}").contains("ctx.state"));
    }

    #[test]
    fn script_host_state_is_not_saved_on_failure() {
        let vm = fake_vm();
        let host = FakeHost::default();
        let inst = load(&vm, "function f(ev, ctx) ctx.state.n = 9 error('stop') end");
        let err = run(
            &vm,
            &inst,
            &host,
            "f",
            r#"{"n":1}"#,
            &event(Kind::Tick, 1),
            BUDGET,
        );
        assert!(err.is_err());
    }
}
