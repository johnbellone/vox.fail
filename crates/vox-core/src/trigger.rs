//! Triggers: the entities that say when a script runs (docs/design/scripting.md, Data model).
//! A trigger names a script by its hash, a global function in it, what makes it run (a box a
//! player steps into, a prop they use, a channel, a timer) and the JSON parameters it is given.
//! This module holds the values and checks them. Whether an editor may place one is a rule for
//! the edit that places it (`edit.rs`); running the script is the server's job.
//!
//! As with the other entities, the variant order of [`Watch`] and [`On`] is part of the format:
//! add new ones at the end.

use serde::{Deserialize, Serialize};

use crate::entity::{EntityId, EntityWhy, MAX_NAME, strip_control, text};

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
        if self.params.len() > MAX_PARAMS {
            return Err(EntityWhy::TooBig);
        }
        match serde_json::from_str::<serde_json::Value>(&self.params) {
            Ok(v @ serde_json::Value::Object(_)) => {
                if depth(&v) > MAX_PARAMS_DEPTH {
                    return Err(EntityWhy::TooBig);
                }
            }
            _ => return Err(EntityWhy::Invalid),
        }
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
}
