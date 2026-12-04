//! Working blocks (block-catalogue.md, section 8): what a `Use` does to the block it is used on.
//!
//! A usable block toggles to its pair. A door, gate or trapdoor panel toggles to the variant with
//! its open/shut word swapped (the name says which: `oak_door_n_shut_low` pairs with
//! `oak_door_n_open_low`). Other pairs are listed by name in `data/works.json`. A door panel also
//! opens or shuts the grid of panels it is joined to ([`door_grid`]). These are pure rules: the
//! world (`world.rs`) checks reach and rights and makes the edits.
//!
//! Decisions (lead, P7.2): doors, gates, trapdoors and buttons may be used by anyone who can
//! reach them. Levers need the same build rights as an edit, since they change a circuit for
//! good. Reach is an edit's (`Why::TooFar`). `works.json`'s `free` lists the bases that need no
//! rights (buttons, P7.7); panels are free by their family. Plates are in neither list and are never
//! used by hand: the tick presses them, and a hand toggle would flicker and give no pulse. A
//! pressed button is not toggled by `Use` either (`world.rs`). Only the panel used is checked
//! for reach and rights: the rest of its grid changes with it, wherever it stands (doors are free to use).
//! A grid is walked only as far as [`GRID_VISIT_MOST`] panels, so one use stays cheap on a huge wall.
//!
//! Variant keys (from `vox-core::shape`): a door is `<facing>_<open|shut>_<low|high>`, a trapdoor
//! `<facing>_<bottom|top>_<open|shut>`, a gate `<facing>_<open|shut>`. Names are read here by
//! their shape, not by the families file, so the server needs no `shapes.json`.

use std::collections::{HashMap, HashSet, VecDeque};

/// A block position, as the world uses it.
pub type Cell = [i32; 3];

/// Most cells one door use opens or shuts (block-catalogue.md, section 8).
pub const GRID_MOST: usize = 64;
/// Most panels one door use visits while it walks its grid. A builder can lay a wall of thousands
/// of panels, and a use runs on the world's one thread, so the walk stops here. The walk is
/// breadth-first, so the panels it stops short of are the far ones.
pub const GRID_VISIT_MOST: usize = 1024;

const FACINGS: [&str; 4] = ["n", "e", "s", "w"];

/// A door, gate or trapdoor panel's name taken apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Panel<'a> {
    /// the base block the panel is made of (`oak` for `oak_door_n_shut_low`)
    pub base: &'a str,
    /// "door", "gate" or "trapdoor"
    pub family: &'a str,
    /// "n", "e", "s" or "w"
    pub facing: &'a str,
    pub open: bool,
    /// byte range of the open/shut word in the name, so it can be swapped in place
    state: (usize, usize),
}

fn is_facing(t: &str) -> bool {
    FACINGS.contains(&t)
}

fn is_state(t: &str) -> bool {
    matches!(t, "open" | "shut")
}

/// The panel a name is, or `None` for any other block. The family's key is the last part of the
/// name, so the search runs from the right and the base is everything before it.
pub fn parse_panel(name: &str) -> Option<Panel<'_>> {
    // each token with its byte offset in `name`
    let mut toks: Vec<(usize, &str)> = Vec::new();
    let mut at = 0;
    for t in name.split('_') {
        toks.push((at, t));
        at += t.len() + 1;
    }
    for i in (1..toks.len()).rev() {
        let family = toks[i].1;
        let tail: Vec<&str> = toks[i + 1..].iter().map(|t| t.1).collect();
        // the facing, and the index in `tail` of the open/shut word
        let (facing, state) = match (family, tail.as_slice()) {
            ("door", [f, s, p]) if is_facing(f) && is_state(s) && matches!(*p, "low" | "high") => (*f, 1),
            ("trapdoor", [f, p, s]) if is_facing(f) && matches!(*p, "bottom" | "top") && is_state(s) => (*f, 2),
            ("gate", [f, s]) if is_facing(f) && is_state(s) => (*f, 1),
            _ => continue,
        };
        let base = &name[..toks[i].0 - 1];
        if base.is_empty() {
            return None;
        }
        let (off, word) = toks[i + 1 + state];
        return Some(Panel { base, family, facing, open: word == "open", state: (off, off + word.len()) });
    }
    None
}

/// The panel's name with its open/shut word set to `open`. `None` for a name that is not a panel.
pub fn set_open(name: &str, open: bool) -> Option<String> {
    let p = parse_panel(name)?;
    let word = if open { "open" } else { "shut" };
    Some(format!("{}{}{}", &name[..p.state.0], word, &name[p.state.1..]))
}

/// Whether a panel is open (`None` for a name that is not a panel).
pub fn panel_open(name: &str) -> Option<bool> {
    parse_panel(name).map(|p| p.open)
}

/// The six cells next to `c` (none that overflow an `i32`).
fn neighbours(c: Cell) -> impl Iterator<Item = Cell> {
    (0..3).flat_map(move |axis| {
        [-1i32, 1].into_iter().filter_map(move |d| {
            let mut n = c;
            n[axis] = c[axis].checked_add(d)?;
            Some(n)
        })
    })
}

/// Squared distance between two cells, in whole blocks.
fn dist2(a: Cell, b: Cell) -> i64 {
    (0..3)
        .map(|i| {
            let d = i64::from(a[i]) - i64::from(b[i]);
            d * d
        })
        .sum()
}

/// The cells a door use at `start` opens or shuts: the panels joined to `start` through their six
/// neighbours, of the same family, base and facing (a door with doors, a trapdoor with trapdoors,
/// a gate with gates). `get` gives the palette name at a cell, `None` for air or outside. A
/// panel's open or shut state does not matter: the whole grid is one set. If the grid has more
/// than [`GRID_MOST`] cells, the walk stops at [`GRID_VISIT_MOST`] panels and only the nearest
/// [`GRID_MOST`] of those are returned (nearest by squared distance from `start`, ties in cell order
/// (x, y, z)), so the same use always picks the same cells: the nearest 64 of the first 1024 panels reached. `start` is always first
/// when it is a panel, and nothing is returned when it is not.
pub fn door_grid<'a>(start: Cell, get: impl Fn(Cell) -> Option<&'a str>) -> Vec<Cell> {
    let Some(first) = get(start).and_then(parse_panel) else {
        return Vec::new();
    };
    // breadth-first, so the walk reaches the panels nearest `start` (in steps) first
    let mut seen = HashSet::from([start]);
    let mut queue = VecDeque::from([start]);
    let mut cells = Vec::new();
    while let Some(c) = queue.pop_front() {
        cells.push(c);
        if cells.len() == GRID_VISIT_MOST {
            break;
        }
        for n in neighbours(c) {
            if seen.contains(&n) {
                continue;
            }
            let joined = get(n)
                .and_then(parse_panel)
                .is_some_and(|p| p.family == first.family && p.base == first.base && p.facing == first.facing);
            if joined {
                seen.insert(n);
                queue.push_back(n);
            }
        }
    }
    cells.sort_by_key(|c| (dist2(*c, start), *c));
    cells.truncate(GRID_MOST);
    cells
}

/// How many sim ticks a pressed button stays pressed. A use at tick T presses it; it is released
/// in tick T + `BUTTON_TICKS`, so the solve of tick T + 1 sees it as a source and no later one does.
/// A pressed button the server finds with no timer (a world just opened, or a builder's own block)
/// is released in the tick after the one it is found in, so a reopened world never holds one
/// pressed and its pulse is as long as a use's.
pub const BUTTON_TICKS: u64 = 2;

/// How far above a plate's cell (blocks) a player's feet may be and still stand on it. A plate is
/// a sixteenth high, but a body may rest on the cell's top as on a full block, so the cell above
/// counts too, with this much room for the feet to be a little off the top.
const PLATE_SLACK: f32 = 0.25;

/// The palette ids of plates and buttons, read once from the palette's names (`<base>_plate_pressed`,
/// `<base>_button_<side>_pressed` and their `released` twins, from `vox-core::shape`). The tick
/// reads blocks by id, so it must not parse a name per cell.
#[derive(Clone, Debug, Default)]
pub struct Presses {
    /// plate id -> (is it pressed, the id of its other state)
    plates: HashMap<u16, (bool, u16)>,
    /// button id -> (is it pressed, the id of its other state)
    buttons: HashMap<u16, (bool, u16)>,
}

impl Presses {
    /// The plates and buttons in a palette (id = index + 1). A pressed name whose released twin is
    /// not in the palette is left out.
    pub fn from_palette(names: &[String]) -> Presses {
        let id_of = |n: &str| names.iter().position(|p| p == n).and_then(|i| u16::try_from(i + 1).ok());
        let mut out = Presses::default();
        for (i, name) in names.iter().enumerate() {
            let Some(me) = u16::try_from(i + 1).ok() else { break };
            let Some(stem) = name.strip_suffix("_pressed") else { continue };
            if let Some(base) = stem.strip_suffix("_plate") {
                if let Some(up) = id_of(&format!("{base}_plate_released")) {
                    out.plates.insert(me, (true, up));
                    out.plates.insert(up, (false, me));
                }
            } else if let Some((head, side)) = stem.rsplit_once('_') {
                let is_side = side.len() == 1 && "udnesw".contains(side);
                let up = head.strip_suffix("_button").filter(|_| is_side).and_then(|base| id_of(&format!("{base}_button_{side}_released")));
                if let Some(up) = up {
                    out.buttons.insert(me, (true, up));
                    out.buttons.insert(up, (false, me));
                }
            }
        }
        out
    }

    /// Every plate and button id, pressed or not.
    pub fn ids(&self) -> impl Iterator<Item = u16> + '_ {
        self.plates.keys().chain(self.buttons.keys()).copied()
    }

    /// For a plate block: whether it is pressed, and the id of its other state.
    pub fn plate(&self, block: u16) -> Option<(bool, u16)> {
        self.plates.get(&block).copied()
    }

    /// For a button block: whether it is pressed, and the id of its other state.
    pub fn button(&self, block: u16) -> Option<(bool, u16)> {
        self.buttons.get(&block).copied()
    }

    /// For a pressed button block: the id of its released state.
    pub fn button_up(&self, block: u16) -> Option<u16> {
        self.button(block).filter(|(pressed, _)| *pressed).map(|(_, up)| up)
    }
}

/// Whether a player whose feet are at `feet` (blocks) is on or in the plate at `cell`: the feet are
/// in the cell, or in the cell above it and no more than [`PLATE_SLACK`] over its top.
pub fn stands_on(feet: [f32; 3], cell: Cell) -> bool {
    if !feet.iter().all(|v| v.is_finite()) {
        return false;
    }
    let at = [feet[0].floor(), feet[1].floor(), feet[2].floor()];
    if at[0] != cell[0] as f32 || at[2] != cell[2] as f32 {
        return false;
    }
    at[1] == cell[1] as f32 || (at[1] == cell[1] as f32 + 1.0 && feet[1] - at[1] <= PLATE_SLACK)
}

/// Whether a player whose feet are at `feet` is within [`vox_core::circuit::SENSOR_RANGE`] blocks of
/// the sensor at `cell`: the straight-line (Euclidean) distance from the middle of the cell to the
/// feet, not a box distance.
pub fn near_sensor(feet: [f32; 3], cell: Cell) -> bool {
    if !feet.iter().all(|v| v.is_finite()) {
        return false;
    }
    let range = f64::from(vox_core::circuit::SENSOR_RANGE);
    let d2: f64 = (0..3).map(|i| (f64::from(cell[i]) + 0.5 - f64::from(feet[i])).powi(2)).sum();
    d2 <= range * range
}

/// The toggle table and the free bases, from `data/works.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Works {
    /// pairs of block names; each name is in at most one pair
    toggles: Vec<(String, String)>,
    /// bases whose blocks need no build rights to use
    free: Vec<String>,
}

impl Works {
    /// The table in `data/works.json`, built into the server. A broken file is a bug in the data,
    /// so this panics rather than running without it.
    pub fn builtin() -> Works {
        Works::parse(include_str!("../../../data/works.json")).expect("data/works.json")
    }

    /// Reads `{"version":1,"toggles":[["a","b"],...],"free":[...]}`. It refuses another version,
    /// an empty or repeated name, a pair of a name with itself, and a pair that names a panel
    /// (panels pair by their own key, not by the table).
    pub fn parse(text: &str) -> Result<Works, String> {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("works.json: {e}"))?;
        if v.get("version").and_then(|x| x.as_u64()) != Some(1) {
            return Err("works.json: version must be 1".into());
        }
        let pairs = v.get("toggles").and_then(|x| x.as_array()).ok_or("works.json: toggles must be a list")?;
        let mut toggles = Vec::with_capacity(pairs.len());
        let mut seen: HashSet<&str> = HashSet::new();
        for pair in pairs {
            let names: Option<Vec<&str>> = pair.as_array().and_then(|p| p.iter().map(|n| n.as_str()).collect());
            let (a, b) = match names.as_deref() {
                Some([a, b]) => (*a, *b),
                _ => return Err("works.json: each toggle is a pair of names".into()),
            };
            if a.is_empty() || b.is_empty() || a == b || parse_panel(a).is_some() || parse_panel(b).is_some() {
                return Err(format!("works.json: bad toggle {a} {b}"));
            }
            if !seen.insert(a) || !seen.insert(b) {
                return Err(format!("works.json: {a} or {b} is in more than one toggle"));
            }
            toggles.push((a.to_string(), b.to_string()));
        }
        let free = match v.get("free") {
            None => Vec::new(),
            Some(list) => list
                .as_array()
                .ok_or("works.json: free must be a list")?
                .iter()
                .map(|n| n.as_str().map(str::to_string).ok_or("works.json: free names are strings"))
                .collect::<Result<Vec<_>, _>>()?,
        };
        Ok(Works { toggles, free })
    }

    /// The block a block of this name toggles to, or `None` when it is not usable. A panel
    /// flips its open/shut word; any other name is usable only if the table pairs it.
    pub fn toggle_of(&self, name: &str) -> Option<String> {
        for (a, b) in &self.toggles {
            if a == name {
                return Some(b.clone());
            }
            if b == name {
                return Some(a.clone());
            }
        }
        let p = parse_panel(name)?;
        set_open(name, !p.open)
    }

    /// Whether anyone who can reach a block of this name may use it, without build rights.
    pub fn usable_without_rights(&self, name: &str) -> bool {
        if parse_panel(name).is_some() {
            return true;
        }
        self.free.iter().any(|f| f == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lever_table() -> Works {
        Works::parse(r#"{"version":1,"toggles":[["lever_off","lever_on"]]}"#).unwrap()
    }

    /// A grid's cells, from a list of (cell, name).
    fn grid_of(names: &[(Cell, &'static str)], start: Cell) -> Vec<Cell> {
        let map: HashMap<Cell, &str> = names.iter().copied().collect();
        door_grid(start, |c| map.get(&c).copied())
    }

    #[test]
    fn panels_flip_their_open_word() {
        let w = Works::default();
        assert_eq!(w.toggle_of("oak_door_n_shut_low").as_deref(), Some("oak_door_n_open_low"));
        assert_eq!(w.toggle_of("oak_door_n_open_low").as_deref(), Some("oak_door_n_shut_low"));
        assert_eq!(w.toggle_of("oak_trapdoor_e_top_shut").as_deref(), Some("oak_trapdoor_e_top_open"));
        assert_eq!(w.toggle_of("oak_gate_s_open").as_deref(), Some("oak_gate_s_shut"));
        assert_eq!(w.toggle_of("oak_planks"), None, "a plain block is not usable");
        assert_eq!(w.toggle_of("stone_door_x_shut_low"), None, "x is not a facing");
    }

    #[test]
    fn a_base_with_underscores_keeps_its_name() {
        let p = parse_panel("dark_oak_door_w_open_high").unwrap();
        assert_eq!((p.base, p.family, p.facing, p.open), ("dark_oak", "door", "w", true));
        assert_eq!(set_open("dark_oak_door_w_open_high", false).as_deref(), Some("dark_oak_door_w_shut_high"));
    }

    #[test]
    fn a_table_pair_toggles_both_ways() {
        let w = lever_table();
        assert_eq!(w.toggle_of("lever_off").as_deref(), Some("lever_on"));
        assert_eq!(w.toggle_of("lever_on").as_deref(), Some("lever_off"));
        assert_eq!(w.toggle_of("lever_mid"), None);
    }

    #[test]
    fn panels_are_free_and_levers_need_rights() {
        let w = lever_table();
        assert!(w.usable_without_rights("oak_door_n_shut_low"));
        assert!(w.usable_without_rights("oak_gate_n_shut"));
        assert!(!w.usable_without_rights("lever_off"));
        let free = Works::parse(r#"{"version":1,"toggles":[],"free":["button"]}"#).unwrap();
        assert!(free.usable_without_rights("button"));
        assert!(!free.usable_without_rights("lever_off"));
    }

    #[test]
    fn bad_works_files_are_refused() {
        assert!(Works::parse(r#"{"version":2,"toggles":[]}"#).is_err());
        assert!(Works::parse(r#"{"version":1,"toggles":[["a","a"]]}"#).is_err());
        assert!(Works::parse(r#"{"version":1,"toggles":[["a","b"],["b","c"]]}"#).is_err());
        assert!(Works::parse(r#"{"version":1,"toggles":[["oak_door_n_shut_low","x"]]}"#).is_err());
        assert!(Works::parse(r#"{"version":1,"toggles":[["a"]]}"#).is_err());
    }

    #[test]
    fn the_built_in_table_reads() {
        assert_eq!(Works::builtin().toggle_of("oak_gate_n_shut").as_deref(), Some("oak_gate_n_open"));
    }

    #[test]
    fn a_four_by_eight_door_is_one_grid() {
        // low and high name the hinge end of the wall (x here), not the height; the grid ignores them
        let mut names = Vec::new();
        for x in 0..4 {
            for y in 0..8 {
                names.push(([x, y, 0], if x < 2 { "oak_door_n_shut_low" } else { "oak_door_n_shut_high" }));
            }
        }
        let cells = grid_of(&names, [0, 0, 0]);
        assert_eq!(cells.len(), 32, "all 32 panels are joined");
        assert_eq!(cells[0], [0, 0, 0], "the used panel is first");
    }

    #[test]
    fn a_big_grid_takes_the_64_nearest_the_same_way_twice() {
        let names: Vec<(Cell, &'static str)> = (0..10).flat_map(|x| (0..10).map(move |z| ([x, 0, z], "oak_door_n_shut_low"))).collect();
        let first = grid_of(&names, [0, 0, 0]);
        assert_eq!(first.len(), GRID_MOST);
        assert_eq!(first, grid_of(&names, [0, 0, 0]), "the same set every time");
        let mut all: Vec<Cell> = names.iter().map(|(c, _)| *c).collect();
        all.sort_by_key(|c| (dist2(*c, [0, 0, 0]), *c));
        assert_eq!(first, all[..GRID_MOST].to_vec(), "the nearest by distance, then cell order");
    }

    #[test]
    fn other_bases_facings_and_families_are_not_in_the_grid() {
        let mut names: Vec<(Cell, &'static str)> = (0..3).flat_map(|x| (0..3).map(move |z| ([x, 0, z], "oak_door_n_shut_low"))).collect();
        names.push(([3, 0, 0], "birch_door_n_shut_low"));
        names.push(([0, 0, 3], "oak_door_e_shut_low"));
        names.push(([1, 0, 3], "oak_trapdoor_n_bottom_shut"));
        names.push(([2, 0, 3], "oak_gate_n_shut"));
        let cells = grid_of(&names, [0, 0, 0]);
        assert_eq!(cells.len(), 9);
        assert!(cells.iter().all(|c| c[0] < 3 && c[2] < 3));
    }

    #[test]
    fn a_wall_of_panels_is_walked_only_as_far_as_the_cap() {
        // 100 by 100 panels in one wall: the walk must stop at GRID_VISIT_MOST, not visit them all
        let calls = std::cell::Cell::new(0usize);
        let wall = |c: Cell| {
            calls.set(calls.get() + 1);
            let on = c[1] == 0 && (0..100).contains(&c[0]) && (0..100).contains(&c[2]);
            on.then_some("oak_door_n_shut_low")
        };
        let first = door_grid([0, 0, 0], wall);
        assert_eq!(first.len(), GRID_MOST);
        assert!(calls.get() <= 6 * GRID_VISIT_MOST + 1, "{} lookups", calls.get());
        assert_eq!(first, door_grid([0, 0, 0], wall), "the same set twice");
        // breadth-first from the corner, 1024 panels reach at most 44 steps out (45 * 46 / 2 > 1024)
        assert!(first.iter().all(|c| c[0] + c[2] <= 44), "{first:?}");
    }

    #[test]
    fn a_plain_block_has_no_grid() {
        assert!(grid_of(&[([0, 0, 0], "stone")], [0, 0, 0]).is_empty());
    }
}

/// The server's `Use` in a world: reach, rights and the edits a use makes (`world.rs`,
/// `use_block`). Each test makes its own world over a small palette of door, trapdoor, gate and
/// lever names. The tests are under `works::` so `cargo test -p vox-server works::` runs them.
#[cfg(test)]
mod use_tests {
    use super::*;
    use crate::{Config, Plot, WorldState};
    use axum::extract::ws::Message;
    use tokio::sync::mpsc;
    use vox_core::Why;
    use vox_core::wire::{self, PROTOCOL, ToClient, ToServer};

    /// Where the test player stands: in reach of the origin.
    const AT: [f32; 3] = [0.5, 3.0, 0.5];

    /// The palette of every test world. Block 1 is stone; the rest are panels and levers.
    const PALETTE: &[&str] = &[
        "stone",
        "oak_door_n_shut_low",
        "oak_door_n_open_low",
        "oak_door_n_shut_high",
        "oak_door_n_open_high",
        "birch_door_n_shut_low",
        "oak_door_e_shut_low",
        "oak_trapdoor_n_bottom_shut",
        "oak_trapdoor_n_bottom_open",
        "oak_gate_n_shut",
        "oak_gate_n_open",
        "lever_off",
        "lever_on",
    ];

    /// A world with no weather and no fire, and a rate that never refuses a use.
    fn open(name: &str) -> WorldState {
        let dir = std::env::temp_dir().join(format!("vox-works-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.db"));
        let _ = std::fs::remove_file(&p);
        let mut c = Config::new(p.to_str().unwrap(), PALETTE.iter().map(|n| n.to_string()).collect());
        c.name = "unit".into();
        c.fire = false;
        c.snow = false;
        c.wet = false;
        c.edit_rate = 1_000_000.0;
        WorldState::open(c).unwrap()
    }

    fn id(s: &WorldState, name: &str) -> u16 {
        (s.cfg.palette.iter().position(|n| n == name).unwrap() + 1) as u16
    }

    /// Sets a block with no checks, as a saved world would hold it.
    fn put(s: &mut WorldState, cell: [i32; 3], name: &str) {
        let b = id(s, name);
        s.world.set(cell, b);
    }

    fn name_at(s: &WorldState, cell: [i32; 3]) -> String {
        s.cfg.palette[usize::from(s.world.get(cell)) - 1].clone()
    }

    /// A signed-in player (account 7) standing at `AT`, with the messages of its join drained.
    fn join(s: &mut WorldState) -> (u64, mpsc::Receiver<Message>) {
        let (tx, mut rx) = mpsc::channel(16_384);
        s.join(1, tx, PROTOCOL, "Ann".into(), vec![], Some(7), Some(AT), None);
        let _ = drain(&mut rx);
        (1, rx)
    }

    fn move_to(s: &mut WorldState, conn: u64, to: [f32; 3]) {
        s.players.get_mut(&conn).unwrap().at = Some(to);
    }

    fn use_cell(s: &mut WorldState, conn: u64, cell: [i32; 3]) {
        s.message(conn, ToServer::UseBlock { id: 9, cell });
    }

    fn drain(rx: &mut mpsc::Receiver<Message>) -> Vec<ToClient> {
        let mut out = Vec::new();
        while let Ok(m) = rx.try_recv() {
            if let Message::Binary(b) = m {
                out.push(wire::decode(&b).unwrap());
            }
        }
        out
    }

    /// The cells a use edited, sorted, and the player each edit is logged under.
    fn edited(msgs: &[ToClient]) -> (Vec<[i32; 3]>, Vec<u32>) {
        let mut cells = Vec::new();
        let mut players = Vec::new();
        for m in msgs {
            if let ToClient::Edits(v) = m {
                for a in v {
                    cells.push(a.cell);
                    players.push(a.player);
                }
            }
        }
        cells.sort();
        (cells, players)
    }

    fn refusal(msgs: &[ToClient]) -> Option<Why> {
        msgs.iter().find_map(|m| match m {
            ToClient::Refused { why, .. } => Some(*why),
            _ => None,
        })
    }

    #[test]
    fn too_far_is_refused() {
        let mut s = open("too-far");
        put(&mut s, [0, 0, 0], "oak_door_n_shut_low");
        let (conn, mut rx) = join(&mut s);
        move_to(&mut s, conn, [200.0, 3.0, 200.0]);
        use_cell(&mut s, conn, [0, 0, 0]);
        let msgs = drain(&mut rx);
        assert_eq!(refusal(&msgs), Some(Why::TooFar));
        assert_eq!(name_at(&s, [0, 0, 0]), "oak_door_n_shut_low", "nothing changed");
    }

    #[test]
    fn an_unusable_block_does_nothing() {
        let mut s = open("unusable");
        put(&mut s, [0, 0, 0], "stone");
        let (conn, mut rx) = join(&mut s);
        use_cell(&mut s, conn, [0, 0, 0]);
        let msgs = drain(&mut rx);
        assert!(msgs.is_empty(), "no refusal and no edit for stone");
        assert_eq!(name_at(&s, [0, 0, 0]), "stone");
    }

    #[test]
    fn a_door_panel_opens_and_shuts() {
        let mut s = open("panel");
        put(&mut s, [0, 0, 0], "oak_door_n_shut_low");
        let (conn, mut rx) = join(&mut s);
        use_cell(&mut s, conn, [0, 0, 0]);
        let (cells, players) = edited(&drain(&mut rx));
        assert_eq!(cells, [[0, 0, 0]]);
        assert_eq!(players, [wire::CIRCUIT_PLAYER], "the change is logged as the circuit's");
        assert_eq!(name_at(&s, [0, 0, 0]), "oak_door_n_open_low");
        use_cell(&mut s, conn, [0, 0, 0]);
        drain(&mut rx);
        assert_eq!(name_at(&s, [0, 0, 0]), "oak_door_n_shut_low", "and back");
    }

    #[test]
    fn a_four_by_eight_door_opens_as_one() {
        let mut s = open("tall-door");
        for x in 0..4 {
            for y in 0..8 {
                // low and high are the hinge end (x here), as in the test above
                let name = if x < 2 { "oak_door_n_shut_low" } else { "oak_door_n_shut_high" };
                put(&mut s, [x, y, 0], name);
            }
        }
        let (conn, mut rx) = join(&mut s);
        use_cell(&mut s, conn, [0, 0, 0]);
        let (cells, _) = edited(&drain(&mut rx));
        assert_eq!(cells.len(), 32, "all 32 panels open with the one used");
        for x in 0..4 {
            for y in 0..8 {
                let want = if x < 2 { "oak_door_n_open_low" } else { "oak_door_n_open_high" };
                assert_eq!(name_at(&s, [x, y, 0]), want, "panel {x} {y}");
            }
        }
    }

    #[test]
    fn a_big_grid_opens_64_cells_the_same_set_twice() {
        let mut s = open("big-grid");
        for x in 0..10 {
            for z in 0..10 {
                put(&mut s, [x, 0, z], "oak_door_n_shut_low");
            }
        }
        let (conn, mut rx) = join(&mut s);
        use_cell(&mut s, conn, [0, 0, 0]);
        let (first, _) = edited(&drain(&mut rx));
        assert_eq!(first.len(), GRID_MOST, "only 64 of the 100 open");
        let open_now = (0..10)
            .flat_map(|x| (0..10).map(move |z| [x, 0, z]))
            .filter(|c| name_at(&s, *c) == "oak_door_n_open_low")
            .count();
        assert_eq!(open_now, GRID_MOST);
        use_cell(&mut s, conn, [0, 0, 0]);
        let (second, _) = edited(&drain(&mut rx));
        assert_eq!(second, first, "the same 64 shut again");
    }

    #[test]
    fn a_panel_of_another_base_or_facing_beside_the_grid_is_left_out() {
        let mut s = open("mixed");
        for x in 0..3 {
            for z in 0..3 {
                put(&mut s, [x, 0, z], "oak_door_n_shut_low");
            }
        }
        put(&mut s, [3, 0, 0], "birch_door_n_shut_low");
        put(&mut s, [0, 0, 3], "oak_door_e_shut_low");
        put(&mut s, [1, 0, 3], "oak_trapdoor_n_bottom_shut");
        put(&mut s, [2, 0, 3], "oak_gate_n_shut");
        let (conn, mut rx) = join(&mut s);
        use_cell(&mut s, conn, [0, 0, 0]);
        let (cells, _) = edited(&drain(&mut rx));
        assert_eq!(cells.len(), 9, "only the 3 by 3 oak north doors");
        assert_eq!(name_at(&s, [3, 0, 0]), "birch_door_n_shut_low");
        assert_eq!(name_at(&s, [0, 0, 3]), "oak_door_e_shut_low");
        assert_eq!(name_at(&s, [2, 0, 3]), "oak_gate_n_shut");
    }

    #[test]
    fn a_lever_without_rights_is_refused_and_a_builder_may_pull_it() {
        let mut s = open("lever");
        s.cfg.works = Works::parse(r#"{"version":1,"toggles":[["lever_off","lever_on"]]}"#).unwrap();
        put(&mut s, [0, 0, 0], "lever_off");
        put(&mut s, [1, 0, 0], "oak_door_n_shut_low");
        s.plots = vec![Plot { x0: -10, z0: -10, x1: 10, z1: 10, builders: vec![99] }];
        let (conn, mut rx) = join(&mut s);
        use_cell(&mut s, conn, [0, 0, 0]);
        assert_eq!(refusal(&drain(&mut rx)), Some(Why::Claimed), "account 7 may not build here");
        assert_eq!(name_at(&s, [0, 0, 0]), "lever_off");
        use_cell(&mut s, conn, [1, 0, 0]);
        let (cells, _) = edited(&drain(&mut rx));
        assert_eq!(cells, [[1, 0, 0]], "a door is free to use in a plot");
        s.plots[0].builders = vec![7];
        use_cell(&mut s, conn, [0, 0, 0]);
        let (cells, _) = edited(&drain(&mut rx));
        assert_eq!(cells, [[0, 0, 0]]);
        assert_eq!(name_at(&s, [0, 0, 0]), "lever_on");
    }
}

/// The real data files in a world: `data/blocks.json`, `shapes.json`, `circuits.json` and
/// `works.json` (the server's built-in table), so a mistake in a block's name or a part's facing
/// shows here. The tests are under `works::` so `cargo test -p vox-server works::` runs them, and
/// the circuit ones are named `circuit_` so `cargo test -p vox-server circuit` runs them too.
#[cfg(test)]
mod real_tests {
    use super::*;
    use crate::{Config, Plot, WorldState};
    use axum::extract::ws::Message;
    use tokio::sync::mpsc;
    use vox_core::Why;
    use vox_core::circuit::{Facing, PartKind};
    use vox_core::state::Kind;
    use vox_core::wire::{self, PROTOCOL, ToClient, ToServer};

    const BLOCKS: &str = include_str!("../../../data/blocks.json");
    const SHAPES: &str = include_str!("../../../data/shapes.json");
    const CIRCUITS: &str = include_str!("../../../data/circuits.json");

    /// Where the test player stands: in reach of the origin, and 2.5 blocks from a sensor there.
    const AT: [f32; 3] = [0.5, 3.0, 0.5];

    /// A world over the real palette and parts, with fire, snow and wetness off.
    fn open(name: &str) -> WorldState {
        let dir = std::env::temp_dir().join(format!("vox-works-real-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.db"));
        let _ = std::fs::remove_file(&p);
        let palette = vox_core::palette_names_with(BLOCKS, SHAPES).unwrap();
        let mut c = Config::new(p.to_str().unwrap(), palette);
        c.name = "unit".into();
        c.circuits_json = Some(CIRCUITS.into());
        c.fire = false;
        c.snow = false;
        c.wet = false;
        c.edit_rate = 1_000_000.0;
        WorldState::open(c).unwrap()
    }

    fn id(s: &WorldState, name: &str) -> u16 {
        (s.cfg.palette.iter().position(|n| n == name).unwrap_or_else(|| panic!("no block {name}")) + 1) as u16
    }

    fn put(s: &mut WorldState, cell: [i32; 3], name: &str) {
        let b = id(s, name);
        s.world.set(cell, b);
    }

    fn name_at(s: &WorldState, cell: [i32; 3]) -> String {
        s.cfg.palette[usize::from(s.world.get(cell)) - 1].clone()
    }

    fn charged(s: &WorldState, c: [i32; 3]) -> u16 {
        s.world.state(c, Kind::Charged)
    }

    fn join(s: &mut WorldState) -> (u64, mpsc::Receiver<Message>) {
        let (tx, mut rx) = mpsc::channel(16_384);
        s.join(1, tx, PROTOCOL, "Ann".into(), vec![], Some(7), Some(AT), None);
        while rx.try_recv().is_ok() {}
        (1, rx)
    }

    fn move_to(s: &mut WorldState, conn: u64, to: [f32; 3]) {
        s.players.get_mut(&conn).unwrap().at = Some(to);
    }

    fn use_cell(s: &mut WorldState, conn: u64, cell: [i32; 3]) {
        s.message(conn, ToServer::UseBlock { id: 9, cell });
    }

    /// The cells the messages edited, and the players the edits are under.
    fn edited(rx: &mut mpsc::Receiver<Message>) -> (Vec<[i32; 3]>, Vec<u32>) {
        let (mut cells, mut players) = (Vec::new(), Vec::new());
        while let Ok(m) = rx.try_recv() {
            let Message::Binary(b) = m else { continue };
            if let ToClient::Edits(v) = wire::decode(&b).unwrap() {
                for a in v {
                    cells.push(a.cell);
                    players.push(a.player);
                }
            }
        }
        (cells, players)
    }

    /// The refusal the messages carry, if any (the messages are taken).
    fn refusal(rx: &mut mpsc::Receiver<Message>) -> Option<Why> {
        let mut why = None;
        while let Ok(m) = rx.try_recv() {
            let Message::Binary(b) = m else { continue };
            if let ToClient::Refused { why: w, .. } = wire::decode(&b).unwrap() {
                why = Some(w);
            }
        }
        why
    }

    /// Two wires along +x from `from`, then a switch lamp; returns the lamp's cell.
    fn wires_and_lamp(s: &mut WorldState, from: [i32; 3]) -> [i32; 3] {
        put(s, from, "wire_wire");
        put(s, [from[0] + 1, from[1], from[2]], "wire_wire");
        let lamp = [from[0] + 2, from[1], from[2]];
        put(s, lamp, "switch_lamp");
        lamp
    }

    #[test]
    fn circuits_file_reads_against_the_real_palette() {
        let s = open("parts");
        let part = |n: &str| s.circuit_rules.part(id(&s, n)).copied().unwrap_or_else(|| panic!("{n} is not a part"));
        assert_eq!(part("lever_lever_u_on").kind, PartKind::Source);
        assert_eq!(part("plate_metal_plate_pressed").kind, PartKind::Source);
        assert_eq!(part("generator").kind, PartKind::Generator);
        assert_eq!(part("wire_wire").kind, PartKind::Conductor);
        assert_eq!(part("switch_lamp").kind, PartKind::Sink);
        assert_eq!(part("sensor").kind, PartKind::Sensor);
        let relay = part("relay_relay_e_4");
        assert_eq!((relay.kind, relay.delay, relay.facing), (PartKind::Relay, 4, Some(Facing::PosX)));
        assert_eq!(part("gate_xor_logic_n").facing, Some(Facing::NegZ));
        assert_eq!(part("inverter_logic_w").facing, Some(Facing::NegX));
        assert!(s.circuit_rules.part(id(&s, "lever_lever_u_off")).is_none(), "an off lever is not a source");
        assert!(s.circuit_rules.part(id(&s, "button_wood_button_u_released")).is_none());
    }

    #[test]
    fn a_lever_toggles_and_needs_rights_but_a_button_does_not() {
        let mut s = open("lever");
        for side in ["u", "d", "n", "e", "s", "w"] {
            let (off, on) = (format!("lever_lever_{side}_off"), format!("lever_lever_{side}_on"));
            assert_eq!(s.cfg.works.toggle_of(&off).as_deref(), Some(on.as_str()));
            assert_eq!(s.cfg.works.toggle_of(&on).as_deref(), Some(off.as_str()));
            assert!(!s.cfg.works.usable_without_rights(&off), "a lever needs build rights");
        }
        assert!(s.cfg.works.usable_without_rights("button_stone_button_n_released"));
        assert!(!s.cfg.works.usable_without_rights("plate_wood_plate_released"), "plates are in no list");
        put(&mut s, [0, 0, 0], "lever_lever_u_off");
        let (conn, mut rx) = join(&mut s);
        use_cell(&mut s, conn, [0, 0, 0]);
        let (cells, players) = edited(&mut rx);
        assert_eq!((cells, players), (vec![[0, 0, 0]], vec![wire::CIRCUIT_PLAYER]), "one edit, as the circuit's");
        assert_eq!(name_at(&s, [0, 0, 0]), "lever_lever_u_on");
        use_cell(&mut s, conn, [0, 0, 0]);
        assert_eq!(name_at(&s, [0, 0, 0]), "lever_lever_u_off");
    }

    #[test]
    fn circuit_lever_wires_and_switch_lamp_charge_and_clear() {
        let mut s = open("lever-lamp");
        put(&mut s, [0, 0, 0], "lever_lever_u_on");
        let lamp = wires_and_lamp(&mut s, [1, 0, 0]);
        s.sim_run(1);
        assert_eq!(charged(&s, [1, 0, 0]), 14);
        assert_eq!(charged(&s, lamp), 12, "the lamp is charged after one tick");
        put(&mut s, [0, 0, 0], "lever_lever_u_off");
        s.sim_run(1);
        assert_eq!(charged(&s, lamp), 0, "and dark once the lever is off");
        assert_eq!(charged(&s, [1, 0, 0]), 0);
    }

    #[test]
    fn a_button_presses_and_goes_up_after_two_ticks() {
        let mut s = open("button");
        put(&mut s, [0, 0, 0], "button_wood_button_u_released");
        let lamp = wires_and_lamp(&mut s, [1, 0, 0]);
        let (conn, mut rx) = join(&mut s);
        use_cell(&mut s, conn, [0, 0, 0]);
        assert_eq!(edited(&mut rx).0, [[0, 0, 0]]);
        assert_eq!(name_at(&s, [0, 0, 0]), "button_wood_button_u_pressed");
        s.sim_run(1);
        assert_eq!(name_at(&s, [0, 0, 0]), "button_wood_button_u_pressed", "still down after one tick");
        assert!(charged(&s, lamp) > 0, "the pulse reaches the lamp");
        s.sim_run(1);
        assert_eq!(name_at(&s, [0, 0, 0]), "button_wood_button_u_released", "up after two");
        assert_eq!(charged(&s, lamp), 0);
        assert!(edited(&mut rx).0.contains(&[0, 0, 0]), "the release is sent as an edit");
        s.sim_run(3);
        assert_eq!(name_at(&s, [0, 0, 0]), "button_wood_button_u_released", "it stays up");
    }

    #[test]
    fn a_pressed_button_with_no_timer_is_released() {
        // a world just opened holds no timers, so the button would stay down for good without this
        let mut s = open("button-open");
        put(&mut s, [0, 0, 0], "button_stone_button_n_pressed");
        s.sim_run(1);
        assert_eq!(name_at(&s, [0, 0, 0]), "button_stone_button_n_pressed");
        s.sim_run(1);
        assert_eq!(name_at(&s, [0, 0, 0]), "button_stone_button_n_released");
        assert!(s.button_timers.is_empty());
    }

    #[test]
    fn a_plate_presses_while_a_player_stands_on_it() {
        let mut s = open("plate");
        put(&mut s, [0, 0, 0], "plate_stone_plate_released");
        let lamp = wires_and_lamp(&mut s, [1, 0, 0]);
        let (conn, _rx) = join(&mut s);
        s.sim_run(1);
        assert_eq!(name_at(&s, [0, 0, 0]), "plate_stone_plate_released", "nobody on it");
        assert_eq!(charged(&s, lamp), 0);
        move_to(&mut s, conn, [0.5, 0.0625, 0.5]);
        s.sim_run(1);
        assert_eq!(name_at(&s, [0, 0, 0]), "plate_stone_plate_pressed");
        assert_eq!(charged(&s, lamp), 12, "the plate is a source in the tick it is pressed");
        s.sim_run(3);
        assert_eq!(name_at(&s, [0, 0, 0]), "plate_stone_plate_pressed", "down while they stand");
        move_to(&mut s, conn, [3.5, 0.0, 3.5]);
        s.sim_run(1);
        assert_eq!(name_at(&s, [0, 0, 0]), "plate_stone_plate_released");
        assert_eq!(charged(&s, lamp), 0);
    }

    #[test]
    fn stands_on_means_in_the_cell_or_just_above_it() {
        let cell = [4, 2, -3];
        assert!(stands_on([4.5, 2.06, -2.5], cell), "in the cell");
        assert!(stands_on([4.5, 3.0, -2.5], cell), "on the cell's top");
        assert!(!stands_on([4.5, 3.6, -2.5], cell), "jumping over it");
        assert!(!stands_on([5.5, 2.06, -2.5], cell), "next to it");
        assert!(!stands_on([4.5, 1.9, -2.5], cell), "below it");
        assert!(!stands_on([f32::NAN, 2.0, -2.5], cell));
    }

    #[test]
    fn a_sensor_reads_the_straight_line_distance() {
        let cell = [0, 0, 0];
        assert!(near_sensor([8.5, 0.5, 0.5], cell), "8 blocks away is in range");
        assert!(!near_sensor([9.0, 0.5, 0.5], cell), "8.5 is not");
        assert!(!near_sensor([6.5, 6.5, 6.5], cell), "6 along each axis is 10.4 blocks away, not in range");
        assert!(!near_sensor([f32::INFINITY, 0.0, 0.0], cell));
    }

    #[test]
    fn circuit_sensor_charges_while_a_player_is_near() {
        let mut s = open("sensor");
        put(&mut s, [0, 0, 0], "sensor");
        let lamp = wires_and_lamp(&mut s, [1, 0, 0]);
        s.sim_run(1);
        assert_eq!(charged(&s, lamp), 0, "no player, no charge");
        let (conn, _rx) = join(&mut s);
        s.sim_run(1);
        assert_eq!(charged(&s, lamp), 12, "a player 2.5 blocks away");
        move_to(&mut s, conn, [40.0, 3.0, 40.0]);
        s.sim_run(1);
        assert_eq!(charged(&s, lamp), 0, "gone");
    }

    /// A gate facing east at (1, 0, 0), a lever at each side input (z - 1 and z + 1) when asked
    /// for, and a wire and a lamp in front. Whether the lamp is charged after a few ticks.
    fn gate_lit(kind: &str, name: &str, left: bool, right: bool) -> bool {
        let mut s = open(name);
        put(&mut s, [1, 0, 0], &format!("gate_{kind}_logic_e"));
        if left {
            put(&mut s, [1, 0, -1], "lever_lever_u_on");
        }
        if right {
            put(&mut s, [1, 0, 1], "lever_lever_u_on");
        }
        put(&mut s, [2, 0, 0], "wire_wire");
        put(&mut s, [3, 0, 0], "switch_lamp");
        s.sim_run(4);
        charged(&s, [3, 0, 0]) > 0
    }

    #[test]
    fn circuit_gates_follow_their_tables_on_the_real_data() {
        for (l, r) in [(false, false), (true, false), (false, true), (true, true)] {
            let tag = format!("{}{}", u8::from(l), u8::from(r));
            assert_eq!(gate_lit("and", &format!("and{tag}"), l, r), l && r, "and {l} {r}");
            assert_eq!(gate_lit("or", &format!("or{tag}"), l, r), l || r, "or {l} {r}");
            assert_eq!(gate_lit("xor", &format!("xor{tag}"), l, r), l != r, "xor {l} {r}");
        }
    }

    #[test]
    fn circuit_inverter_is_charged_when_its_input_is_not() {
        let mut s = open("inverter");
        // the input is behind it (west of an east-facing inverter): an off lever there
        put(&mut s, [0, 0, 0], "lever_lever_u_off");
        put(&mut s, [1, 0, 0], "inverter_logic_e");
        put(&mut s, [2, 0, 0], "wire_wire");
        put(&mut s, [3, 0, 0], "switch_lamp");
        s.sim_run(4);
        assert!(charged(&s, [3, 0, 0]) > 0, "no input, so the output is on");
        put(&mut s, [0, 0, 0], "lever_lever_u_on");
        s.sim_run(4);
        assert_eq!(charged(&s, [3, 0, 0]), 0, "input on, so the output is off");
    }

    #[test]
    fn circuit_real_lever_is_refused_and_button_accepted_in_a_claimed_plot() {
        let mut s = open("claimed");
        put(&mut s, [0, 0, 0], "lever_lever_u_off");
        put(&mut s, [1, 0, 0], "button_stone_button_n_released");
        s.plots = vec![Plot { x0: -10, z0: -10, x1: 10, z1: 10, builders: vec![99] }];
        let (conn, mut rx) = join(&mut s);
        use_cell(&mut s, conn, [0, 0, 0]);
        assert_eq!(refusal(&mut rx), Some(Why::Claimed), "account 7 may not build here");
        assert_eq!(name_at(&s, [0, 0, 0]), "lever_lever_u_off");
        use_cell(&mut s, conn, [1, 0, 0]);
        let (cells, _) = edited(&mut rx);
        assert_eq!(cells, [[1, 0, 0]], "a button is free to press in a plot");
        assert_eq!(name_at(&s, [1, 0, 0]), "button_stone_button_n_pressed");
    }

    #[test]
    fn circuit_plates_are_not_usable_by_hand() {
        let mut s = open("plates-by-hand");
        put(&mut s, [0, 0, 0], "plate_stone_plate_released");
        put(&mut s, [2, 0, 0], "plate_metal_plate_pressed");
        let (conn, mut rx) = join(&mut s);
        use_cell(&mut s, conn, [0, 0, 0]);
        use_cell(&mut s, conn, [2, 0, 0]);
        assert_eq!(refusal(&mut rx), None, "a plate does nothing, and says nothing");
        assert!(edited(&mut rx).0.is_empty(), "no edit");
        assert_eq!(name_at(&s, [0, 0, 0]), "plate_stone_plate_released");
        assert_eq!(name_at(&s, [2, 0, 0]), "plate_metal_plate_pressed");
    }

    #[test]
    fn circuit_a_pressed_button_is_not_toggled_by_a_second_use() {
        let mut s = open("button-twice");
        put(&mut s, [0, 0, 0], "button_wood_button_u_released");
        let (conn, mut rx) = join(&mut s);
        use_cell(&mut s, conn, [0, 0, 0]);
        assert_eq!(edited(&mut rx).0, [[0, 0, 0]]);
        use_cell(&mut s, conn, [0, 0, 0]);
        assert!(edited(&mut rx).0.is_empty(), "a second use changes nothing");
        assert_eq!(name_at(&s, [0, 0, 0]), "button_wood_button_u_pressed", "the press stands");
        s.sim_run(2);
        assert_eq!(name_at(&s, [0, 0, 0]), "button_wood_button_u_released", "and comes up on its timer");
    }

    #[test]
    fn circuit_a_button_does_nothing_with_circuits_off() {
        // with no circuit tick nothing would bring a pressed button up, so it is not pressed at all
        let mut s = open("button-off");
        s.cfg.circuits = false;
        put(&mut s, [0, 0, 0], "button_wood_button_u_released");
        let (conn, mut rx) = join(&mut s);
        use_cell(&mut s, conn, [0, 0, 0]);
        assert!(edited(&mut rx).0.is_empty(), "no edit");
        assert_eq!(name_at(&s, [0, 0, 0]), "button_wood_button_u_released");
        assert!(s.button_timers.is_empty());
    }
}
