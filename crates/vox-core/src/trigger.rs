//! Triggers: the entities that say when a script runs (docs/design/scripting.md, Data model).
//! A trigger names a script by its hash, a global function in it, what makes it run (a box a
//! player steps into, a prop they use, a channel, a timer) and the JSON parameters it is given.
//! This module holds the values and checks them. Whether an editor may place one is a rule for
//! the edit that places it (`edit.rs`); running the script is the server's job.
//!
//! As with the other entities, the variant order of [`Watch`] and [`On`] is part of the format:
//! add new ones at the end.

use serde::{Deserialize, Serialize};

use crate::edit::PlotArea;
use crate::entity::{EntityId, EntityWhy, MAX_NAME, strip_control, text};
use crate::world::{Bounds, Cell};

/// Most characters in a script's function name (its first character plus 31 more).
pub const MAX_FUNC: usize = 32;
/// Most bytes of a trigger's parameters (JSON text).
pub const MAX_PARAMS: usize = 4096;
/// Deepest a trigger's parameters may nest, counting the outer object as 1: a Lua table of
/// tables, not a document.
pub const MAX_PARAMS_DEPTH: usize = 8;
/// Most characters in the reason a trigger was switched off.
pub const MAX_OFF: usize = 160;
/// How far from the origin a box's corner may be, in blocks (1,048,576 either way). A proposal
/// (scripting.md); unlike `entity::MAX_PAINT_CELL`, this is measured in blocks, not cells.
pub const MAX_TRIGGER_COORD: i32 = 1 << 20;
/// Most cells along one side of a box watch.
pub const MAX_BOX_SIDE: i32 = 64;
/// Longest a timer watch waits, in seconds.
pub const MAX_EVERY_S: u16 = 3600;

/// A script trigger (docs/design/scripting.md). Placed like a doorway; its position is the
/// `min` corner of a box, and it has no position otherwise.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Trigger {
    /// shown in the editor and the log: at most [`MAX_NAME`] characters, no control characters
    pub name: String,
    pub watch: Watch,
    /// which events it wants: a non-empty, duplicate-free subset of what `watch` allows
    pub on: Vec<On>,
    /// the script: the first 16 bytes of the BLAKE3 of its source
    pub script: [u8; 16],
    /// a global function of that script: `[A-Za-z_][A-Za-z0-9_]{0,31}`
    pub func: String,
    /// a JSON object as text, at most [`MAX_PARAMS`] bytes (postcard cannot carry a
    /// `serde_json::Value`, so this is text, as `Settings` is)
    pub params: String,
    /// the editor who last changed it (anything but pausing it); `None`: it came from a level
    /// file and nobody has changed it since
    pub owner: Option<u64>,
    /// false: never called. The runtime sets it false on switch-off; an editor sets it to pause
    pub enabled: bool,
    /// why the runtime switched it off, at most [`MAX_OFF`] characters; `None` while enabled
    pub off: Option<String>,
}

impl Trigger {
    pub const VERSION: u16 = 1;

    /// Strips control characters from the text fields (`name`, `func`, `off`), as the other
    /// components' `tidy` does. For authored input only; call [`Trigger::validate`] on anything
    /// from the network.
    pub fn tidy(&mut self) {
        self.name = strip_control(&self.name);
        self.func = strip_control(&self.func);
        if let Some(off) = &mut self.off {
            *off = strip_control(off.as_str());
        }
    }

    /// Checks every value against its cap (see the constants above), the watch's box or timer,
    /// and the events against what the watch allows.
    pub fn validate(&self) -> Result<(), EntityWhy> {
        text(&self.name, MAX_NAME)?;
        if self.func.len() > MAX_FUNC {
            return Err(EntityWhy::TooBig);
        }
        if !is_func(&self.func) {
            return Err(EntityWhy::Invalid);
        }
        check_params(&self.params)?;
        if let Some(off) = &self.off {
            text(off, MAX_OFF)?;
        }
        // a trigger that is switched off is disabled; one that is enabled has no reason to give
        if self.enabled && self.off.is_some() {
            return Err(EntityWhy::Invalid);
        }
        self.watch.validate()?;
        if self.on.is_empty() {
            return Err(EntityWhy::Invalid);
        }
        for (i, on) in self.on.iter().enumerate() {
            if !self.watch.allows(*on) || self.on[..i].contains(on) {
                return Err(EntityWhy::Invalid);
            }
        }
        Ok(())
    }
}

/// What a trigger watches.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Watch {
    /// the cells `min..=max`, each side 1 to [`MAX_BOX_SIDE`] cells (`min <= max` per axis)
    Box { min: [i32; 3], max: [i32; 3] },
    /// one placed prop; it is checked when placed, and if it is later removed the trigger
    /// simply never fires
    Prop { prop: EntityId },
    Channel { channel: u16 },
    /// every `every_s` seconds, 1 to [`MAX_EVERY_S`]
    Timer { every_s: u16 },
}

impl Watch {
    /// Checks the box's corners and sides, or the timer's period.
    fn validate(&self) -> Result<(), EntityWhy> {
        match self {
            Watch::Box { min, max } => {
                // checked before any subtraction, so the sides below cannot overflow
                if min.iter().chain(max.iter()).any(|c| !(-MAX_TRIGGER_COORD..=MAX_TRIGGER_COORD).contains(c)) {
                    return Err(EntityWhy::Invalid);
                }
                for axis in 0..3 {
                    if min[axis] > max[axis] {
                        return Err(EntityWhy::Invalid);
                    }
                    let side = max[axis] - min[axis] + 1;
                    if !(1..=MAX_BOX_SIDE).contains(&side) {
                        return Err(EntityWhy::TooBig);
                    }
                }
                Ok(())
            }
            Watch::Prop { .. } | Watch::Channel { .. } => Ok(()),
            Watch::Timer { every_s } => {
                if (1..=MAX_EVERY_S).contains(every_s) { Ok(()) } else { Err(EntityWhy::Invalid) }
            }
        }
    }

    /// Whether this watch may listen to `on` (the table in scripting.md, Data model).
    pub fn allows(&self, on: On) -> bool {
        match self {
            Watch::Box { .. } => matches!(on, On::Enter | On::Leave),
            Watch::Prop { .. } => matches!(on, On::Use | On::State),
            Watch::Channel { .. } => matches!(on, On::Signal),
            Watch::Timer { .. } => matches!(on, On::Tick),
        }
    }
}

/// The events a trigger may run on.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum On {
    /// a player's checked position moves into the box
    Enter,
    /// a player's checked position moves out of the box, or the player leaves the world
    Leave,
    /// a player uses the prop (`ToServer::Use`)
    Use,
    /// the prop's state changed, for any cause
    State,
    /// `vox.channel.send` on the watch's channel
    Signal,
    /// a script tick, every `every_s` seconds
    Tick,
}

/// Whether `s` is a Luau identifier of the kind a trigger may call: `[A-Za-z_][A-Za-z0-9_]*`,
/// at most [`MAX_FUNC`] characters (checked by the caller, which reports the length first).
fn is_func(s: &str) -> bool {
    let mut b = s.bytes();
    matches!(b.next(), Some(c) if c.is_ascii_alphabetic() || c == b'_') && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// How deeply a JSON value nests: a scalar is 0, an array or object is one more than its
/// deepest child. Parsing already refuses nesting past serde_json's own limit, so this
/// recursion is bounded.
fn depth(v: &serde_json::Value) -> usize {
    match v {
        serde_json::Value::Array(a) => 1 + a.iter().map(depth).max().unwrap_or(0),
        serde_json::Value::Object(o) => 1 + o.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// Checks a trigger's parameters: a JSON object of at most [`MAX_PARAMS`] bytes, nested at most
/// [`MAX_PARAMS_DEPTH`] deep. Unlike a state, they may hold lists and objects (`ctx.params`).
pub fn check_params(params: &str) -> Result<(), EntityWhy> {
    if params.len() > MAX_PARAMS {
        return Err(EntityWhy::TooBig);
    }
    match serde_json::from_str::<serde_json::Value>(params) {
        Ok(v @ serde_json::Value::Object(_)) => {
            if depth(&v) > MAX_PARAMS_DEPTH {
                return Err(EntityWhy::TooBig);
            }
            Ok(())
        }
        _ => Err(EntityWhy::Invalid),
    }
}

/// Most keys a script's `ctx.state` may hold.
pub const MAX_STATE_KEYS: usize = 32;
/// Most bytes of a string in a script's state.
pub const MAX_STATE_STR: usize = 256;
/// Most bytes of a trigger's saved state (JSON text).
pub const MAX_STATE: usize = 4096;

/// Checks a trigger's saved state (scripting.md, the state rule): a JSON object, flat, of at most
/// [`MAX_STATE_KEYS`] keys, each a Luau identifier of at most [`MAX_FUNC`] characters, whose
/// values are finite numbers, booleans or strings of at most [`MAX_STATE_STR`] bytes (no lists,
/// objects or nulls), and at most [`MAX_STATE`] bytes in all. A state that breaks it fails the
/// call that tried to save it.
pub fn check_state_json(json: &str) -> Result<(), EntityWhy> {
    if json.len() > MAX_STATE {
        return Err(EntityWhy::TooBig);
    }
    let serde_json::Value::Object(map) = serde_json::from_str::<serde_json::Value>(json).map_err(|_| EntityWhy::Invalid)? else {
        return Err(EntityWhy::Invalid);
    };
    if map.len() > MAX_STATE_KEYS {
        return Err(EntityWhy::TooBig);
    }
    for (key, value) in &map {
        if key.len() > MAX_FUNC {
            return Err(EntityWhy::TooBig);
        }
        if !is_func(key) {
            return Err(EntityWhy::Invalid);
        }
        match value {
            serde_json::Value::Bool(_) => {}
            serde_json::Value::Number(n) if n.as_f64().is_some_and(f64::is_finite) => {}
            serde_json::Value::String(s) if s.len() <= MAX_STATE_STR => {}
            serde_json::Value::String(_) => return Err(EntityWhy::TooBig),
            _ => return Err(EntityWhy::Invalid),
        }
    }
    Ok(())
}

/// Whose rights judge a script's actions (scripting.md, Authority).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Authority {
    /// a trigger from the world's own level file, unchanged since (no owner): an editor's rights,
    /// never revoked
    World,
    /// a trigger an editor placed: that account's editor rights
    Account(u64),
    /// a pack's trigger: the restricted rights
    Pack { pack: String },
}

/// One action a script asks for: the action rows of the Host API (scripting.md). A call's actions
/// are judged before any is applied. `vox.after` and `vox.log` are not here: they are not judged
/// against the world.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// `vox.blocks.set`
    SetBlock { cell: Cell, name: String },
    /// `vox.blocks.fill`: every cell of `min..=max`
    Fill { min: Cell, max: Cell, name: String },
    /// `vox.props.set_state`; `state` as the script gave it, so it is checked here
    SetPropState { prop: EntityId, state: i64 },
    /// `vox.channel.send`; `state` as the script gave it, so it is checked here
    ChannelSend { channel: u16, state: i64 },
    /// `vox.notice`; with no `player` it goes to the players inside a box trigger
    Notice { text: String, player: Option<u32> },
    /// `vox.players.move`: where the player's feet should be
    Move { player: u32, at: [f32; 3] },
    /// `vox.players.send_through`
    Through { player: u32, portal: String },
    /// `vox.objective.complete`; `None` is the objective's own name
    ObjectiveComplete { name: Option<String> },
    /// `vox.objective.reset`
    ObjectiveReset,
}

/// A prop as the judge sees it: where it stands, and whether its hash is defined by the Pack
/// authority's pack alone (always false for other authorities; see scripting.md, Prop identity).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PropSpot {
    pub at: [f32; 3],
    pub only_pack: bool,
}

/// What judging an action reads. The caller gathers it from the world; nothing here does I/O or
/// reads a clock, so the judge stays pure and wasm-safe (as `edit::Ctx` does).
pub struct ActionCtx<'a> {
    /// the blocks a world may use: lo inclusive, hi exclusive
    pub bounds: Bounds,
    /// the plots: an Account may not edit a cell in someone else's plot
    pub plots: &'a [PlotArea],
    /// whether a block name is in the world's palette and defined by its packs
    pub block_defined: &'a dyn Fn(&str) -> bool,
    /// whether a cell is solid (see `edit::standing_room`)
    pub ground: &'a dyn Fn(Cell) -> bool,
    /// a prop by id, or `None` if there is no such prop
    pub prop: &'a dyn Fn(EntityId) -> Option<PropSpot>,
    /// the trigger's own bound prop's position: a Pack's 16 m rule is measured from it. `None`
    /// for a trigger that is not bound to a prop
    pub anchor: Option<[f32; 3]>,
    /// a player's feet by id, or `None` if no such player is in the world
    pub player: &'a dyn Fn(u32) -> Option<[f32; 3]>,
    /// whether a portal of that name exists and leads somewhere
    pub portal: &'a dyn Fn(&str) -> bool,
    /// whether the trigger is a box trigger (its notices with no player go to the players inside)
    pub box_trigger: bool,
    /// whether the rate limits have room for this action now (the caller's buckets)
    pub rate_ok: &'a dyn Fn(&Action) -> bool,
}

/// Why an action was refused. A refused action fails the whole call, which then applies nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denied {
    /// this authority may not do this kind of action at all (a Pack edits no blocks and moves
    /// no one)
    NotAllowed,
    /// a cell or point outside the world's bounds
    Outside,
    /// a point that is not finite
    NotFinite,
    /// a block name the world does not define
    Undefined,
    /// a cell in someone else's plot
    NotYours,
    /// no prop with that id, or one this authority may not change
    NoProp,
    /// a state outside 0 to [`crate::entity::MAX_PROP_CODE`]
    BadState,
    /// too far: a Pack's 16 m from its prop, or a move past [`MAX_MOVE`]
    TooFar,
    /// no standing room at the point
    Blocked,
    /// no portal of that name, or one that leads nowhere
    NoPortal,
    /// notice text empty or past [`crate::entity::MAX_PROP_TEXT`] characters
    Text,
    /// no such player, or a notice with no player from a trigger that is not a box
    NoPlayer,
    /// an objective name past [`MAX_NAME`] characters
    Name,
    /// the rate limit (notices, block cells) has no room now
    Rate,
}

impl std::fmt::Display for Denied {
    /// A short reason for the log and for `trigger_state.last_error`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let why = match self {
            Denied::NotAllowed => "not allowed for this trigger",
            Denied::Outside => "outside the world",
            Denied::NotFinite => "not a finite position",
            Denied::Undefined => "unknown block",
            Denied::NotYours => "in someone else's plot",
            Denied::NoProp => "no such prop",
            Denied::BadState => "state out of range",
            Denied::TooFar => "too far",
            Denied::Blocked => "no room to stand",
            Denied::NoPortal => "no such portal",
            Denied::Text => "bad text length",
            Denied::NoPlayer => "no such player",
            Denied::Name => "name too long",
            Denied::Rate => "rate limit",
        };
        f.write_str(why)
    }
}

/// How far a script may move a player from where the player is: 128 m, held in blocks.
pub const MAX_MOVE: f32 = crate::in_blocks(128.0);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::Component;
    use crate::wire::{decode, encode};

    fn trigger(watch: Watch, on: Vec<On>) -> Trigger {
        Trigger {
            name: "altar".into(),
            watch,
            on,
            script: [7; 16],
            func: "on_enter".into(),
            params: r#"{"bell":true}"#.into(),
            owner: None,
            enabled: true,
            off: None,
        }
    }

    fn boxed(min: [i32; 3], max: [i32; 3]) -> Trigger {
        trigger(Watch::Box { min, max }, vec![On::Enter])
    }

    #[test]
    fn trigger_postcard_round_trip_of_every_watch() {
        let all = vec![
            Component::Trigger(boxed([-4, 0, 2], [3, 1, 9])),
            Component::Trigger(trigger(Watch::Prop { prop: EntityId(12) }, vec![On::Use, On::State])),
            Component::Trigger(Trigger { owner: Some(7), enabled: false, off: Some("owner is no longer an editor".into()), ..trigger(Watch::Channel { channel: 9 }, vec![On::Signal]) }),
            Component::Trigger(trigger(Watch::Timer { every_s: 60 }, vec![On::Tick])),
        ];
        for c in all {
            let back: Component = decode(&encode(&c)).expect("decodes");
            assert_eq!(back, c);
            assert_eq!(c.validate(), Ok(()));
        }
    }

    #[test]
    fn trigger_first_byte_of_the_component_is_seven() {
        let c = Component::Trigger(boxed([0; 3], [0; 3]));
        assert_eq!(encode(&c)[0], 7);
        assert_eq!(c.name(), "vox::Trigger");
        assert_eq!(c.version(), 1);
    }

    #[test]
    fn trigger_caps_are_checked() {
        assert_eq!(boxed([0; 3], [0; 3]).validate(), Ok(()));
        // name: 32 characters is fine, 33 is too long, a control character is invalid
        assert_eq!(Trigger { name: "a".repeat(MAX_NAME), ..boxed([0; 3], [0; 3]) }.validate(), Ok(()));
        assert_eq!(Trigger { name: "a".repeat(MAX_NAME + 1), ..boxed([0; 3], [0; 3]) }.validate(), Err(EntityWhy::TooBig));
        assert_eq!(Trigger { name: "a\u{7}b".into(), ..boxed([0; 3], [0; 3]) }.validate(), Err(EntityWhy::Invalid));
        // function: a Luau identifier, at most 32 characters
        assert_eq!(Trigger { func: "_on2".into(), ..boxed([0; 3], [0; 3]) }.validate(), Ok(()));
        assert_eq!(Trigger { func: "2on".into(), ..boxed([0; 3], [0; 3]) }.validate(), Err(EntityWhy::Invalid));
        assert_eq!(Trigger { func: "".into(), ..boxed([0; 3], [0; 3]) }.validate(), Err(EntityWhy::Invalid));
        assert_eq!(Trigger { func: "a-b".into(), ..boxed([0; 3], [0; 3]) }.validate(), Err(EntityWhy::Invalid));
        assert_eq!(Trigger { func: "f".repeat(MAX_FUNC + 1), ..boxed([0; 3], [0; 3]) }.validate(), Err(EntityWhy::TooBig));
        // parameters: an object, at most 4096 bytes, nested at most 8 deep
        assert_eq!(Trigger { params: "[1]".into(), ..boxed([0; 3], [0; 3]) }.validate(), Err(EntityWhy::Invalid));
        assert_eq!(Trigger { params: "{".into(), ..boxed([0; 3], [0; 3]) }.validate(), Err(EntityWhy::Invalid));
        let pad = format!(r#"{{"s":"{}"}}"#, "x".repeat(MAX_PARAMS - 8));
        assert_eq!(pad.len(), MAX_PARAMS);
        assert_eq!(Trigger { params: pad.clone(), ..boxed([0; 3], [0; 3]) }.validate(), Ok(()));
        assert_eq!(Trigger { params: format!("{pad} "), ..boxed([0; 3], [0; 3]) }.validate(), Err(EntityWhy::TooBig));
        // n objects, one inside the other
        let deep = |n: usize| format!("{}1{}", r#"{"a":"#.repeat(n), "}".repeat(n));
        assert_eq!(Trigger { params: deep(MAX_PARAMS_DEPTH), ..boxed([0; 3], [0; 3]) }.validate(), Ok(()));
        assert_eq!(Trigger { params: deep(MAX_PARAMS_DEPTH + 1), ..boxed([0; 3], [0; 3]) }.validate(), Err(EntityWhy::TooBig));
        // off: at most 160 characters, and never with enabled
        assert_eq!(Trigger { enabled: false, off: Some("o".repeat(MAX_OFF)), ..boxed([0; 3], [0; 3]) }.validate(), Ok(()));
        assert_eq!(Trigger { enabled: false, off: Some("o".repeat(MAX_OFF + 1)), ..boxed([0; 3], [0; 3]) }.validate(), Err(EntityWhy::TooBig));
        assert_eq!(Trigger { off: Some("gone".into()), ..boxed([0; 3], [0; 3]) }.validate(), Err(EntityWhy::Invalid));
        // box corners within MAX_TRIGGER_COORD, sides 1 to 64, min <= max
        let edge = MAX_TRIGGER_COORD;
        assert_eq!(boxed([-edge, 0, 0], [-edge + 63, 0, 0]).validate(), Ok(()));
        assert_eq!(boxed([edge, 0, 0], [edge, 0, 0]).validate(), Ok(()));
        assert_eq!(boxed([edge + 1, 0, 0], [edge + 1, 0, 0]).validate(), Err(EntityWhy::Invalid));
        assert_eq!(boxed([i32::MIN, 0, 0], [0, 0, 0]).validate(), Err(EntityWhy::Invalid));
        assert_eq!(boxed([0, 0, 0], [63, 0, 0]).validate(), Ok(()));
        assert_eq!(boxed([0, 0, 0], [64, 0, 0]).validate(), Err(EntityWhy::TooBig));
        assert_eq!(boxed([0, 0, 1], [0, 0, 0]).validate(), Err(EntityWhy::Invalid));
        // timer: 1 to 3600 seconds
        assert_eq!(trigger(Watch::Timer { every_s: 1 }, vec![On::Tick]).validate(), Ok(()));
        assert_eq!(trigger(Watch::Timer { every_s: 3600 }, vec![On::Tick]).validate(), Ok(()));
        assert_eq!(trigger(Watch::Timer { every_s: 0 }, vec![On::Tick]).validate(), Err(EntityWhy::Invalid));
        assert_eq!(trigger(Watch::Timer { every_s: 3601 }, vec![On::Tick]).validate(), Err(EntityWhy::Invalid));
    }

    #[test]
    fn trigger_watch_and_on_matrix() {
        let watches = [Watch::Box { min: [0; 3], max: [0; 3] }, Watch::Prop { prop: EntityId(1) }, Watch::Channel { channel: 2 }, Watch::Timer { every_s: 5 }];
        let ons = [On::Enter, On::Leave, On::Use, On::State, On::Signal, On::Tick];
        for w in &watches {
            for on in ons {
                let ok = trigger(w.clone(), vec![on]).validate().is_ok();
                assert_eq!(ok, w.allows(on), "{w:?} with {on:?}");
            }
            assert_eq!(trigger(w.clone(), vec![]).validate(), Err(EntityWhy::Invalid), "{w:?} with no events");
        }
        // the table: each watch allows exactly its own events
        let allowed = |w: &Watch| ons.iter().filter(|on| w.allows(**on)).count();
        assert_eq!(allowed(&watches[0]), 2);
        assert_eq!(allowed(&watches[1]), 2);
        assert_eq!(allowed(&watches[2]), 1);
        assert_eq!(allowed(&watches[3]), 1);
        // every allowed event at once is fine; a duplicate is not
        let both = trigger(Watch::Prop { prop: EntityId(1) }, vec![On::Use, On::State]);
        assert_eq!(both.validate(), Ok(()));
        let twice = trigger(Watch::Prop { prop: EntityId(1) }, vec![On::Use, On::Use]);
        assert_eq!(twice.validate(), Err(EntityWhy::Invalid));
    }

    #[test]
    fn trigger_tidy_strips_control_characters() {
        let mut t = Trigger { name: "al\ttar".into(), func: "on\u{0}_enter".into(), off: Some("gone\n".into()), enabled: false, ..boxed([0; 3], [0; 3]) };
        t.tidy();
        assert_eq!(t.name, "altar");
        assert_eq!(t.func, "on_enter");
        assert_eq!(t.off.as_deref(), Some("gone"));
        assert_eq!(t.validate(), Ok(()));
    }

    #[test]
    fn trigger_settings_refuses_a_triggers_key() {
        let s = Component::Settings(crate::entity::Settings { json: r#"{"triggers":[]}"#.into() });
        assert_eq!(s.validate(), Err(EntityWhy::Invalid));
    }

    #[test]
    fn trigger_rescale_scales_the_box_and_clamps_it() {
        let c = Component::Trigger(boxed([-3, 0, 5], [10, 0, 5]));
        // corners double, like Node.at
        assert_eq!(crate::rescale::component(&c, 2), Component::Trigger(boxed([-6, 0, 10], [20, 0, 10])));
        // a side that doubles past 64 cells is clamped to 64: 40 cells become 80, so 63 after
        let long = Component::Trigger(boxed([0, 0, 0], [39, 0, 0]));
        let Component::Trigger(t) = crate::rescale::component(&long, 2) else { panic!() };
        assert_eq!(t.watch, Watch::Box { min: [0, 0, 0], max: [63, 0, 0] });
        assert_eq!(t.validate(), Ok(()));
        // corners stop at MAX_TRIGGER_COORD, and the side is still clamped near the cap
        let far = Component::Trigger(boxed([MAX_TRIGGER_COORD / 2 + 1, 0, 0], [MAX_TRIGGER_COORD / 2 + 1, 0, 0]));
        let Component::Trigger(t) = crate::rescale::component(&far, 2) else { panic!() };
        assert_eq!(t.watch, Watch::Box { min: [MAX_TRIGGER_COORD, 0, 0], max: [MAX_TRIGGER_COORD, 0, 0] });
        assert_eq!(t.validate(), Ok(()));
        // the other watches are unchanged
        let timer = Component::Trigger(trigger(Watch::Timer { every_s: 9 }, vec![On::Tick]));
        assert_eq!(crate::rescale::component(&timer, 2), timer);
    }

    #[test]
    fn trigger_state_flat_table_rule() {
        assert_eq!(check_state_json("{}"), Ok(()));
        assert_eq!(check_state_json(r#"{"done":true,"uses":3,"name":"bell","_x9":-1.5}"#), Ok(()));
        // not an object, or a list, object or null inside it
        assert_eq!(check_state_json("[]"), Err(EntityWhy::Invalid));
        assert_eq!(check_state_json("3"), Err(EntityWhy::Invalid));
        assert_eq!(check_state_json("{"), Err(EntityWhy::Invalid));
        assert_eq!(check_state_json(r#"{"a":[1]}"#), Err(EntityWhy::Invalid));
        assert_eq!(check_state_json(r#"{"a":{"b":1}}"#), Err(EntityWhy::Invalid));
        assert_eq!(check_state_json(r#"{"a":null}"#), Err(EntityWhy::Invalid));
        // keys: Luau identifiers, at most 32 characters
        assert_eq!(check_state_json(r#"{"2x":1}"#), Err(EntityWhy::Invalid));
        assert_eq!(check_state_json(r#"{"a-b":1}"#), Err(EntityWhy::Invalid));
        assert_eq!(check_state_json(r#"{"":1}"#), Err(EntityWhy::Invalid));
        let k32 = format!(r#"{{"{}":1}}"#, "k".repeat(MAX_FUNC));
        assert_eq!(check_state_json(&k32), Ok(()));
        let k33 = format!(r#"{{"{}":1}}"#, "k".repeat(MAX_FUNC + 1));
        assert_eq!(check_state_json(&k33), Err(EntityWhy::TooBig));
        // at most 32 keys
        let keys = |n: usize| format!("{{{}}}", (0..n).map(|i| format!("\"k{i}\":{i}")).collect::<Vec<_>>().join(","));
        assert_eq!(check_state_json(&keys(MAX_STATE_KEYS)), Ok(()));
        assert_eq!(check_state_json(&keys(MAX_STATE_KEYS + 1)), Err(EntityWhy::TooBig));
        // strings: at most 256 bytes
        let s = |n: usize| format!(r#"{{"s":"{}"}}"#, "x".repeat(n));
        assert_eq!(check_state_json(&s(MAX_STATE_STR)), Ok(()));
        assert_eq!(check_state_json(&s(MAX_STATE_STR + 1)), Err(EntityWhy::TooBig));
        // 4 KiB in all, with each string under 256 bytes: fifteen full strings and one short one
        let full: Vec<String> = (0..15).map(|i| format!("\"k{i}\":\"{}\"", "x".repeat(MAX_STATE_STR))).collect();
        let head = format!("{{{}", full.join(","));
        let rest = MAX_STATE - head.len() - r#","z":""}"#.len();
        let state = format!(r#"{head},"z":"{}"}}"#, "x".repeat(rest));
        assert_eq!(state.len(), MAX_STATE);
        assert_eq!(check_state_json(&state), Ok(()));
        assert_eq!(check_state_json(&state.replacen("\"z\":\"", "\"z\":\"xx", 1)), Err(EntityWhy::TooBig));
    }

    #[test]
    fn trigger_params_object_depth_and_size() {
        assert_eq!(check_params(r#"{"bell":true,"list":[1,2],"o":{"k":"v"}}"#), Ok(()));
        assert_eq!(check_params("{}"), Ok(()));
        assert_eq!(check_params("[1]"), Err(EntityWhy::Invalid));
        assert_eq!(check_params("\"text\""), Err(EntityWhy::Invalid));
        assert_eq!(check_params("{"), Err(EntityWhy::Invalid));
        // unlike a state, parameters may nest, up to MAX_PARAMS_DEPTH
        let deep = |n: usize| format!("{}1{}", r#"{"a":"#.repeat(n), "}".repeat(n));
        assert_eq!(check_params(&deep(MAX_PARAMS_DEPTH)), Ok(()));
        assert_eq!(check_params(&deep(MAX_PARAMS_DEPTH + 1)), Err(EntityWhy::TooBig));
        let pad = format!(r#"{{"s":"{}"}}"#, "x".repeat(MAX_PARAMS - 8));
        assert_eq!(check_params(&pad), Ok(()));
        assert_eq!(check_params(&format!("{pad} ")), Err(EntityWhy::TooBig));
        // validate uses the same rule
        assert_eq!(Trigger { params: deep(MAX_PARAMS_DEPTH + 1), ..boxed([0; 3], [0; 3]) }.validate(), Err(EntityWhy::TooBig));
    }

    #[test]
    fn trigger_authority_and_denied_are_plain_values() {
        let a = Authority::Pack { pack: "crypt-bell".into() };
        assert_ne!(a, Authority::Account(7));
        assert_ne!(Authority::World, Authority::Account(0));
        let reasons = [
            Denied::NotAllowed, Denied::Outside, Denied::NotFinite, Denied::Undefined, Denied::NotYours,
            Denied::NoProp, Denied::BadState, Denied::TooFar, Denied::Blocked, Denied::NoPortal,
            Denied::Text, Denied::NoPlayer, Denied::Name, Denied::Rate,
        ];
        for r in reasons {
            assert!(!r.to_string().is_empty());
        }
        assert_eq!(Denied::Rate.to_string(), "rate limit");
        assert_eq!(Action::ObjectiveReset, Action::ObjectiveReset);
    }
}
