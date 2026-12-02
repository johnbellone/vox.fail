//! Which keys, mouse buttons and gamepad buttons do what. Defaults below; the controls menu
//! changes them, and they're saved with the input settings (a file on the desktop, the
//! browser's local storage on the web).

use std::collections::BTreeMap;

use bevy::{input::gamepad::GamepadButton, prelude::*};
use vox_settings::{ControlSettings, Controls};

use super::{Action, InputSettings};

/// One thing that can be pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Key(KeyCode),
    Mouse(MouseButton),
    Pad(GamepadButton),
}

/// Keyboard and mouse bindings, and gamepad bindings (by button position), per action.
#[derive(Resource, Clone, Debug, PartialEq)]
pub struct Bindings {
    kbm: BTreeMap<Action, Vec<Input>>,
    pad: BTreeMap<Action, Vec<GamepadButton>>,
}

impl Default for Bindings {
    fn default() -> Self {
        use Action::*;
        use GamepadButton as G;
        use Input::{Key as K, Mouse as M};
        let kbm: &[(Action, &[Input])] = &[
            (Forward, &[K(KeyCode::KeyW)]),
            (Backward, &[K(KeyCode::KeyS)]),
            (Left, &[K(KeyCode::KeyA)]),
            (Right, &[K(KeyCode::KeyD)]),
            (Jump, &[K(KeyCode::Space)]),
            (Down, &[K(KeyCode::ShiftLeft)]),
            (Sprint, &[K(KeyCode::ControlLeft)]),
            (Break, &[M(MouseButton::Left)]),
            (Place, &[M(MouseButton::Right)]),
            (Pick, &[M(MouseButton::Middle)]),
            (HotbarNext, &[]),
            (HotbarPrev, &[]),
            (Inventory, &[K(KeyCode::KeyE)]),
            (Menu, &[K(KeyCode::Escape)]),
            (Chat, &[K(KeyCode::KeyT)]),
            (View, &[K(KeyCode::F5), K(KeyCode::KeyV)]),
            (Fly, &[K(KeyCode::KeyF)]),
            (Confirm, &[K(KeyCode::Enter)]),
            (Back, &[K(KeyCode::Escape), K(KeyCode::Backspace)]),
            (TabNext, &[K(KeyCode::Tab), K(KeyCode::PageDown)]),
            (TabPrev, &[K(KeyCode::KeyQ), K(KeyCode::PageUp)]),
            (Alternate, &[K(KeyCode::KeyX)]),
            (QuickWheel, &[K(KeyCode::Tab)]),
            (EmoteWheel, &[K(KeyCode::KeyG)]),
            (LockOn, &[M(MouseButton::Right)]),
            (PushToTalk, &[K(KeyCode::KeyB)]),
            (VoiceChannel, &[K(KeyCode::KeyN)]),
        ];
        let pad: &[(Action, &[GamepadButton])] = &[
            (Jump, &[G::South]),
            (Down, &[G::RightThumb]),
            (Sprint, &[G::LeftThumb]),
            (Break, &[G::RightTrigger2]),
            (Place, &[G::LeftTrigger2]),
            (Pick, &[G::West]),
            // the bumpers hold the two wheels; next and previous block have no button
            (HotbarNext, &[]),
            (HotbarPrev, &[]),
            (QuickWheel, &[G::LeftTrigger]),
            (EmoteWheel, &[G::RightTrigger]),
            (LockOn, &[G::LeftTrigger2]),
            (Inventory, &[G::North]),
            (Menu, &[G::Start]),
            (Chat, &[G::Select]),
            (View, &[G::DPadUp]),
            (Fly, &[G::DPadDown]),
            (Confirm, &[G::South]),
            (Back, &[G::East]),
            (TabNext, &[G::RightTrigger]),
            (TabPrev, &[G::LeftTrigger]),
            (Alternate, &[G::West]),
            (PushToTalk, &[G::DPadRight]),
            (VoiceChannel, &[G::DPadLeft]),
        ];
        Bindings {
            kbm: kbm.iter().map(|(a, i)| (*a, i.to_vec())).collect(),
            pad: pad.iter().map(|(a, b)| (*a, b.to_vec())).collect(),
        }
    }
}

/// Actions with no gamepad button in the defaults, and why. Anything else must have a button (the
/// test below checks this), so a new action is either reachable on a controller or listed here on
/// purpose.
pub const KEYBOARD_ONLY: &[(Action, &str)] = &[
    (Action::HotbarNext, "no free button: every standard one is taken; the block wheel (LB) takes any block or prop"),
    (Action::HotbarPrev, "no free button: every standard one is taken; the block wheel (LB) takes any block or prop"),
];

/// Actions the left stick drives (walking), so they have no button in the table above.
pub const STICK_ACTIONS: &[Action] = &[Action::Forward, Action::Backward, Action::Left, Action::Right];

impl Bindings {
    pub fn kbm(&self, a: Action) -> &[Input] {
        self.kbm.get(&a).map_or(&[], |v| v.as_slice())
    }
    pub fn pad(&self, a: Action) -> &[GamepadButton] {
        self.pad.get(&a).map_or(&[], |v| v.as_slice())
    }
    /// Bind `input` to `a`, replacing that device's bindings for it. Anything else that used
    /// the same input loses it (one input, one action), except actions of another layer (menus,
    /// the emote wheel's lock-on), which share buttons with the game on purpose.
    pub fn set(&mut self, a: Action, input: Input) {
        let clash = |b: Action| b != a && b.layer() == a.layer();
        match input {
            Input::Pad(b) => {
                for (k, v) in self.pad.iter_mut() {
                    if clash(*k) {
                        v.retain(|x| *x != b);
                    }
                }
                self.pad.insert(a, vec![b]);
            }
            other => {
                for (k, v) in self.kbm.iter_mut() {
                    if clash(*k) {
                        v.retain(|x| *x != other);
                    }
                }
                self.kbm.insert(a, vec![other]);
            }
        }
    }
    /// Back to the defaults for one action.
    pub fn reset(&mut self, a: Action) {
        let d = Bindings::default();
        self.kbm.insert(a, d.kbm(a).to_vec());
        self.pad.insert(a, d.pad(a).to_vec());
    }
}

/// Nintendo's convention: confirm on the right, back on the bottom (and X and Y swap).
pub fn nintendo_swap(b: GamepadButton) -> GamepadButton {
    use GamepadButton as G;
    match b {
        G::South => G::East,
        G::East => G::South,
        G::West => G::North,
        G::North => G::West,
        other => other,
    }
}

// ---- names, for saving and for showing

const KEYS: &[(KeyCode, &str)] = &[
    (KeyCode::KeyA, "A"),
    (KeyCode::KeyB, "B"),
    (KeyCode::KeyC, "C"),
    (KeyCode::KeyD, "D"),
    (KeyCode::KeyE, "E"),
    (KeyCode::KeyF, "F"),
    (KeyCode::KeyG, "G"),
    (KeyCode::KeyH, "H"),
    (KeyCode::KeyI, "I"),
    (KeyCode::KeyJ, "J"),
    (KeyCode::KeyK, "K"),
    (KeyCode::KeyL, "L"),
    (KeyCode::KeyM, "M"),
    (KeyCode::KeyN, "N"),
    (KeyCode::KeyO, "O"),
    (KeyCode::KeyP, "P"),
    (KeyCode::KeyQ, "Q"),
    (KeyCode::KeyR, "R"),
    (KeyCode::KeyS, "S"),
    (KeyCode::KeyT, "T"),
    (KeyCode::KeyU, "U"),
    (KeyCode::KeyV, "V"),
    (KeyCode::KeyW, "W"),
    (KeyCode::KeyX, "X"),
    (KeyCode::KeyY, "Y"),
    (KeyCode::KeyZ, "Z"),
    (KeyCode::Digit0, "0"),
    (KeyCode::Space, "Space"),
    (KeyCode::Enter, "Enter"),
    (KeyCode::Escape, "Esc"),
    (KeyCode::Backspace, "Backspace"),
    (KeyCode::Tab, "Tab"),
    (KeyCode::ShiftLeft, "Shift"),
    (KeyCode::ShiftRight, "Right Shift"),
    (KeyCode::ControlLeft, "Ctrl"),
    (KeyCode::ControlRight, "Right Ctrl"),
    (KeyCode::AltLeft, "Alt"),
    (KeyCode::CapsLock, "Caps Lock"),
    (KeyCode::PageUp, "Page Up"),
    (KeyCode::PageDown, "Page Down"),
    (KeyCode::Home, "Home"),
    (KeyCode::End, "End"),
    (KeyCode::Insert, "Insert"),
    (KeyCode::Delete, "Delete"),
    (KeyCode::ArrowUp, "Up"),
    (KeyCode::ArrowDown, "Down"),
    (KeyCode::ArrowLeft, "Left"),
    (KeyCode::ArrowRight, "Right"),
    (KeyCode::Backquote, "`"),
    (KeyCode::Minus, "-"),
    (KeyCode::Equal, "="),
    (KeyCode::BracketLeft, "["),
    (KeyCode::BracketRight, "]"),
    (KeyCode::Semicolon, ";"),
    (KeyCode::Quote, "'"),
    (KeyCode::Comma, ","),
    (KeyCode::Period, "."),
    (KeyCode::Slash, "/"),
    (KeyCode::Backslash, "\\"),
    (KeyCode::F1, "F1"),
    (KeyCode::F2, "F2"),
    (KeyCode::F3, "F3"),
    (KeyCode::F4, "F4"),
    (KeyCode::F5, "F5"),
    (KeyCode::F6, "F6"),
    (KeyCode::F7, "F7"),
    (KeyCode::F8, "F8"),
    (KeyCode::F9, "F9"),
    (KeyCode::F10, "F10"),
];

const MICE: &[(MouseButton, &str)] = &[
    (MouseButton::Left, "Left click"),
    (MouseButton::Right, "Right click"),
    (MouseButton::Middle, "Middle click"),
    (MouseButton::Back, "Mouse back"),
    (MouseButton::Forward, "Mouse forward"),
];

const PAD: &[(GamepadButton, &str)] = &[
    (GamepadButton::South, "South"),
    (GamepadButton::East, "East"),
    (GamepadButton::West, "West"),
    (GamepadButton::North, "North"),
    (GamepadButton::LeftTrigger, "LeftBumper"),
    (GamepadButton::RightTrigger, "RightBumper"),
    (GamepadButton::LeftTrigger2, "LeftTrigger"),
    (GamepadButton::RightTrigger2, "RightTrigger"),
    (GamepadButton::LeftThumb, "LeftStick"),
    (GamepadButton::RightThumb, "RightStick"),
    (GamepadButton::Select, "Select"),
    (GamepadButton::Start, "Start"),
    (GamepadButton::DPadUp, "DPadUp"),
    (GamepadButton::DPadDown, "DPadDown"),
    (GamepadButton::DPadLeft, "DPadLeft"),
    (GamepadButton::DPadRight, "DPadRight"),
];

/// A key's name on a keycap ("Space", "E"); `None` for keys that can't be bound.
pub fn key_name(k: KeyCode) -> Option<&'static str> {
    KEYS.iter().find(|(c, _)| *c == k).map(|(_, n)| *n)
}

pub fn mouse_name(m: MouseButton) -> Option<&'static str> {
    MICE.iter().find(|(c, _)| *c == m).map(|(_, n)| *n)
}

/// Can this key be bound (it has a name)?
pub fn bindable(k: KeyCode) -> bool {
    key_name(k).is_some()
}

fn input_to_str(i: &Input) -> Option<String> {
    match i {
        Input::Key(k) => key_name(*k).map(|n| format!("key:{n}")),
        Input::Mouse(m) => mouse_name(*m).map(|n| format!("mouse:{n}")),
        Input::Pad(b) => PAD.iter().find(|(c, _)| c == b).map(|(_, n)| format!("pad:{n}")),
    }
}

fn input_from_str(s: &str) -> Option<Input> {
    let (kind, name) = s.split_once(':')?;
    match kind {
        "key" => KEYS.iter().find(|(_, n)| *n == name).map(|(c, _)| Input::Key(*c)),
        "mouse" => MICE.iter().find(|(_, n)| *n == name).map(|(c, _)| Input::Mouse(*c)),
        "pad" => PAD.iter().find(|(_, n)| *n == name).map(|(c, _)| Input::Pad(*c)),
        _ => None,
    }
}

/// The layout of the default bindings that saved controls were made from. 1: the bumpers hold
/// the block and emote wheels instead of cycling the hotbar (2026-11-28). Files from before
/// have no version (0) and are moved to it once, by [`Bindings::migrate`].
const LAYOUT: u32 = 1;

/// The name an action is saved under (its variant's name, as serde writes it).
fn action_name(a: Action) -> String {
    serde_json::to_value(a).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
}

/// The action a saved name stands for; `None` for a name this version doesn't know.
fn action_from_name(name: &str) -> Option<Action> {
    Action::ALL.iter().copied().find(|a| action_name(*a) == name)
}

impl From<&InputSettings> for ControlSettings {
    fn from(s: &InputSettings) -> Self {
        ControlSettings { mouse_look: s.mouse_look, stick_look: s.stick_look, invert_y: s.invert_y, dead_zone: s.dead_zone, nintendo_confirm: s.nintendo_confirm }
    }
}

impl From<&ControlSettings> for InputSettings {
    fn from(s: &ControlSettings) -> Self {
        InputSettings { mouse_look: s.mouse_look, stick_look: s.stick_look, invert_y: s.invert_y, dead_zone: s.dead_zone, nintendo_confirm: s.nintendo_confirm }
    }
}

impl Bindings {
    /// What's saved: bindings by name (the file's format is `vox_settings::Controls`).
    fn to_saved(&self, settings: &InputSettings) -> Controls {
        let names = |v: Vec<Input>| v.iter().filter_map(input_to_str).collect::<Vec<_>>();
        Controls {
            version: LAYOUT,
            keyboard: self.kbm.iter().map(|(a, v)| (action_name(*a), names(v.clone()))).collect(),
            gamepad: self.pad.iter().map(|(a, v)| (action_name(*a), names(v.iter().map(|b| Input::Pad(*b)).collect()))).collect(),
            settings: settings.into(),
        }
    }

    fn from_saved(s: &Controls) -> Bindings {
        let mut b = Bindings::default();
        // an action this version doesn't know (from a newer one) is left out
        for (a, v) in s.keyboard.iter().filter_map(|(n, v)| Some((action_from_name(n)?, v))) {
            b.kbm.insert(a, v.iter().filter_map(|n| input_from_str(n)).filter(|i| !matches!(i, Input::Pad(_))).collect());
        }
        for (a, v) in s.gamepad.iter().filter_map(|(n, v)| Some((action_from_name(n)?, v))) {
            let pads = v
                .iter()
                .filter_map(|n| match input_from_str(n) {
                    Some(Input::Pad(p)) => Some(p),
                    _ => None,
                })
                .collect();
            b.pad.insert(a, pads);
        }
        if s.version < LAYOUT {
            b.migrate(s.version);
        }
        b
    }

    /// Move controls saved under an older layout to this one, keeping what the player chose
    /// where it doesn't clash. Layout 1: the bumpers stop cycling blocks and hold the wheels (the
    /// block wheel leaves the d-pad, which then gets the voice channel).
    fn migrate(&mut self, from: u32) {
        use GamepadButton as G;
        if from < 1 {
            for a in [Action::HotbarNext, Action::HotbarPrev] {
                if let Some(v) = self.pad.get_mut(&a) {
                    v.retain(|b| !matches!(b, G::LeftTrigger | G::RightTrigger));
                }
            }
            // the block wheel moves to the left bumper unless the player had put it elsewhere
            if matches!(self.pad(Action::QuickWheel), [] | [G::DPadLeft]) {
                self.set(Action::QuickWheel, Input::Pad(G::LeftTrigger));
            }
            if self.pad(Action::EmoteWheel).is_empty() {
                self.set(Action::EmoteWheel, Input::Pad(G::RightTrigger));
            }
            let taken = |b: &Bindings, btn: G| Action::ALL.iter().any(|a| a.layer() == 1 && b.pad(*a).contains(&btn));
            if self.pad(Action::VoiceChannel).is_empty() && !taken(self, G::DPadLeft) {
                self.set(Action::VoiceChannel, Input::Pad(G::DPadLeft));
            }
            let key_taken = Action::ALL.iter().any(|a| a.layer() == 1 && self.kbm(*a).contains(&Input::Key(KeyCode::KeyG)));
            if self.kbm(Action::EmoteWheel).is_empty() && !key_taken {
                self.kbm.insert(Action::EmoteWheel, vec![Input::Key(KeyCode::KeyG)]);
            }
        }
    }
}

/// The saved bindings and settings as JSON.
pub fn to_json(b: &Bindings, s: &InputSettings) -> String {
    b.to_saved(s).to_json()
}

/// Bindings and settings from JSON; anything missing or unreadable keeps its default.
pub fn from_json(text: &str) -> (Bindings, InputSettings) {
    from_controls(&Controls::from_json(text))
}

fn from_controls(saved: &Controls) -> (Bindings, InputSettings) {
    let b = if saved.keyboard.is_empty() && saved.gamepad.is_empty() { Bindings::default() } else { Bindings::from_saved(saved) };
    (b, (&saved.settings).into())
}

/// The player's saved controls, or the defaults.
pub fn load() -> (Bindings, InputSettings) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        from_controls(&Controls::load(&crate::files::user_dir()))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let stored = web_sys::window()
            .and_then(|w| w.local_storage().ok().flatten())
            .and_then(|s| s.get_item("vox.controls").ok().flatten());
        match stored {
            Some(t) => from_json(&t),
            None => (Bindings::default(), InputSettings::default()),
        }
    }
}

/// Keep the player's controls for next time.
pub fn save(b: &Bindings, s: &InputSettings) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let dir = crate::files::user_dir();
        if let Err(e) = b.to_saved(s).save(&dir) {
            crate::note!("[input] can't save {}: {e}", dir.join(vox_settings::CONTROLS_FILE).display());
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let text = to_json(b, s);
        if let Some(s) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
            let _ = s.set_item("vox.controls", &text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_is_on_a_controller_or_listed_as_keyboard_only() {
        let b = Bindings::default();
        for (a, reason) in KEYBOARD_ONLY {
            assert!(!reason.trim().is_empty(), "{a:?} needs a reason");
        }
        for a in Action::ALL {
            let stick = STICK_ACTIONS.contains(&a);
            let pad = !b.pad(a).is_empty();
            let listed = KEYBOARD_ONLY.iter().any(|(k, _)| *k == a);
            assert!(stick || pad || listed, "{a:?} has no gamepad button and is not in KEYBOARD_ONLY");
            assert!(!(listed && (stick || pad)), "{a:?} is in KEYBOARD_ONLY but has a gamepad button");
        }
    }

    #[test]
    fn every_action_has_a_key_or_is_a_wheel_step() {
        let b = Bindings::default();
        for a in Action::ALL {
            // next and previous block are on the wheel and the number keys, not a key of their own
            let wheel = matches!(a, Action::HotbarNext | Action::HotbarPrev);
            assert!(wheel || !b.kbm(a).is_empty(), "{a:?} has no key");
        }
    }

    #[test]
    fn all_lists_every_action_once() {
        // Action's variants have no explicit numbers, so `as usize` is their place in the enum.
        // LockOn is the last variant: when adding one after it, move this bound.
        let mut places: Vec<usize> = Action::ALL.iter().map(|a| *a as usize).collect();
        places.sort_unstable();
        assert_eq!(places, (0..=Action::LockOn as usize).collect::<Vec<_>>());
    }

    #[test]
    fn saving_and_loading_keeps_bindings_and_settings() {
        let mut b = Bindings::default();
        b.set(Action::Jump, Input::Key(KeyCode::KeyJ));
        b.set(Action::Break, Input::Pad(GamepadButton::RightTrigger));
        let s = InputSettings { invert_y: true, ..default() };
        let (b2, s2) = from_json(&to_json(&b, &s));
        assert_eq!(b2, b);
        assert_eq!(s2, s);
        assert_eq!(from_json("not json").0, Bindings::default());
    }

    /// What the code before `vox-settings` wrote (key order aside) for Jump on J, Break on the
    /// right bumper's button, mouse look 0.005 and inverted Y.
    const WRITTEN_BEFORE: &str = r#"{"gamepad":{"Alternate":["pad:West"],"Back":["pad:East"],"Break":["pad:RightBumper"],"Chat":["pad:Select"],"Confirm":["pad:South"],"Down":["pad:RightStick"],"EmoteWheel":[],"Fly":["pad:DPadDown"],"HotbarNext":[],"HotbarPrev":[],"Inventory":["pad:North"],"Jump":["pad:South"],"LockOn":["pad:LeftTrigger"],"Menu":["pad:Start"],"Pick":["pad:West"],"Place":["pad:LeftTrigger"],"PushToTalk":["pad:DPadRight"],"QuickWheel":["pad:LeftBumper"],"Sprint":["pad:LeftStick"],"TabNext":["pad:RightBumper"],"TabPrev":["pad:LeftBumper"],"View":["pad:DPadUp"],"VoiceChannel":["pad:DPadLeft"]},"keyboard":{"Alternate":["key:X"],"Back":["key:Esc","key:Backspace"],"Backward":["key:S"],"Break":["mouse:Left click"],"Chat":["key:T"],"Confirm":["key:Enter"],"Down":["key:Shift"],"EmoteWheel":["key:G"],"Fly":["key:F"],"Forward":["key:W"],"HotbarNext":[],"HotbarPrev":[],"Inventory":["key:E"],"Jump":["key:J"],"Left":["key:A"],"LockOn":["mouse:Right click"],"Menu":["key:Esc"],"Pick":["mouse:Middle click"],"Place":["mouse:Right click"],"PushToTalk":["key:B"],"QuickWheel":["key:Tab"],"Right":["key:D"],"Sprint":["key:Ctrl"],"TabNext":["key:Tab","key:Page Down"],"TabPrev":["key:Q","key:Page Up"],"View":["key:F5","key:V"],"VoiceChannel":["key:N"]},"settings":{"dead_zone":0.15,"invert_y":true,"mouse_look":0.005,"nintendo_confirm":false,"stick_look":2.6},"version":1}"#;

    #[test]
    fn controls_written_by_the_old_code_load_the_same_and_save_the_same_shape() {
        let mut want = Bindings::default();
        want.set(Action::Jump, Input::Key(KeyCode::KeyJ));
        want.set(Action::Break, Input::Pad(GamepadButton::RightTrigger));
        let settings = InputSettings { invert_y: true, mouse_look: 0.005, ..default() };
        let (b, s) = from_json(WRITTEN_BEFORE);
        assert_eq!(b, want);
        assert_eq!(s, settings);
        let again: serde_json::Value = serde_json::from_str(&to_json(&b, &s)).unwrap();
        let before: serde_json::Value = serde_json::from_str(WRITTEN_BEFORE).unwrap();
        assert_eq!(again, before);
        // the keys are the actions' serde names, one for each action, in both tables
        let keys: Vec<_> = again["keyboard"].as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys.len(), Action::ALL.len());
        assert!(Action::ALL.iter().all(|a| action_from_name(&action_name(*a)) == Some(*a)));
    }

    #[test]
    fn an_action_from_a_newer_version_is_left_out() {
        let (b, _) = from_json(r#"{"version":1,"keyboard":{"Teleport":["key:T"],"Jump":["key:J"]},"gamepad":{}}"#);
        assert_eq!(b.kbm(Action::Jump), &[Input::Key(KeyCode::KeyJ)]);
        assert_eq!(b.kbm(Action::Forward), &[Input::Key(KeyCode::KeyW)]);
    }

    #[test]
    fn the_default_settings_agree_with_the_mirror() {
        assert_eq!(ControlSettings::from(&InputSettings::default()), ControlSettings::default());
        assert_eq!(InputSettings::from(&ControlSettings::default()), InputSettings::default());
    }

    /// Controls saved before the wheels moved to the bumpers (no version, the old layout).
    fn old_layout(quick_wheel: &str) -> String {
        let mut v: serde_json::Value = serde_json::from_str(&to_json(&Bindings::default(), &InputSettings::default())).unwrap();
        let o = v.as_object_mut().unwrap();
        o.remove("version");
        let pad = o.get_mut("gamepad").unwrap().as_object_mut().unwrap();
        pad.insert("QuickWheel".into(), serde_json::json!([format!("pad:{quick_wheel}")]));
        pad.insert("HotbarNext".into(), serde_json::json!(["pad:RightBumper"]));
        pad.insert("HotbarPrev".into(), serde_json::json!(["pad:LeftBumper"]));
        pad.insert("VoiceChannel".into(), serde_json::json!([]));
        pad.remove("EmoteWheel");
        o.get_mut("keyboard").unwrap().as_object_mut().unwrap().remove("EmoteWheel");
        v.to_string()
    }

    #[test]
    fn old_saved_controls_move_the_bumpers_to_the_wheels_once() {
        use GamepadButton as G;
        let old = old_layout("DPadLeft");
        let saved = Controls::from_json(&old);
        assert_eq!(saved.version, 0);
        // the old file really names the old buttons (so the move below is tested, not defaults)
        assert_eq!(input_from_str(&saved.gamepad["HotbarNext"][0]), Some(Input::Pad(G::RightTrigger)));
        let (b, _) = from_json(&old);
        assert_eq!(b.pad(Action::QuickWheel), &[G::LeftTrigger]);
        assert_eq!(b.pad(Action::EmoteWheel), &[G::RightTrigger]);
        assert!(b.pad(Action::HotbarNext).is_empty() && b.pad(Action::HotbarPrev).is_empty());
        assert_eq!(b.pad(Action::VoiceChannel), &[G::DPadLeft]);
        assert_eq!(b.kbm(Action::EmoteWheel), &[Input::Key(KeyCode::KeyG)]);
        assert_eq!(b, Bindings::default(), "old defaults become the new defaults");
        // saved again, it is the new layout and isn't moved twice
        let (again, _) = from_json(&to_json(&b, &InputSettings::default()));
        assert_eq!(again, b);
        // a block wheel the player had moved elsewhere stays where they put it
        let (moved, _) = from_json(&old_layout("North"));
        assert_eq!(moved.pad(Action::QuickWheel), &[G::North]);
        assert_eq!(moved.pad(Action::EmoteWheel), &[G::RightTrigger]);
    }

    #[test]
    fn binding_takes_the_input_from_another_game_action_but_not_from_menus() {
        let mut b = Bindings::default();
        b.set(Action::Fly, Input::Key(KeyCode::Space));
        assert_eq!(b.kbm(Action::Fly), &[Input::Key(KeyCode::Space)]);
        assert!(b.kbm(Action::Jump).is_empty(), "Jump lost Space");
        // South stays Confirm in menus while it becomes Pick in the game
        b.set(Action::Pick, Input::Pad(GamepadButton::South));
        assert_eq!(b.pad(Action::Confirm), &[GamepadButton::South]);
        b.reset(Action::Jump);
        assert_eq!(b.kbm(Action::Jump), &[Input::Key(KeyCode::Space)]);
    }

    #[test]
    fn nintendo_swaps_the_face_buttons_only() {
        assert_eq!(nintendo_swap(GamepadButton::South), GamepadButton::East);
        assert_eq!(nintendo_swap(GamepadButton::North), GamepadButton::West);
        assert_eq!(nintendo_swap(GamepadButton::Start), GamepadButton::Start);
    }
}
