//! Per-block state: what a block carries beyond its id. Fire's burning and char, snow on top of
//! a block, a plant's char. The state lives beside the blocks of its chunk and is cleared when
//! the block at the cell changes, so it never outlives the block it was about (see
//! [`crate::world::World::set`]). The wire and the blob formats are in docs/design/block-state.md.

use crate::world::Cell;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What a cell's state means. The number is the wire's and the blob's, so new kinds go last.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// the absolute tick the fire there ends
    Burning = 1,
    /// how burnt the block is, 1 to 255
    Char = 2,
    /// snow on top, in 1/16 of a block, up to the block's snow hold
    Snow = 3,
    /// a plant's char, 1 to 255, on the plant's root cell
    PlantChar = 4,
    /// how wet the block's top is, in 1/16 of a block, up to the block's `soak` (0 when dry). A
    /// wet cell does not catch fire, and a burning one that gets wet enough goes out.
    Wet = 5,
    /// charge strength, 1 and up, on a cell a circuit reaches (block-catalogue.md section 8).
    /// Written only by the circuit solver; a reaction may read it but never writes it.
    Charged = 6,
}

impl Kind {
    /// The kind with this number, or `None` for one this build doesn't know (skipped, not an error,
    /// so a newer server's kinds don't break an older client).
    pub fn from_u8(v: u8) -> Option<Kind> {
        match v {
            1 => Some(Kind::Burning),
            2 => Some(Kind::Char),
            3 => Some(Kind::Snow),
            4 => Some(Kind::PlantChar),
            5 => Some(Kind::Wet),
            6 => Some(Kind::Charged),
            _ => None,
        }
    }
}

/// Most states one chunk holds. A chunk at the cap refuses a new cell's state; updating or
/// removing one always works. Bounds the work a hostile blob or a fire can cause.
pub const MAX_STATES_PER_CHUNK: usize = 4096;
/// Largest blob [`ChunkStates::decode`] reads.
pub const MAX_STATE_BLOB: usize = 64 * 1024;
/// Cells in a chunk: a state's cell index is below this.
const CELLS: usize = (crate::world::CHUNK * crate::world::CHUNK * crate::world::CHUNK) as usize;

/// Why a state was not stored, or a blob was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateError {
    /// the chunk already holds [`MAX_STATES_PER_CHUNK`] states and this one is new
    Full,
    /// a cell index past the chunk's cells
    Cell,
    /// a blob bigger than [`MAX_STATE_BLOB`]
    TooBig,
    /// a blob with more than [`MAX_STATES_PER_CHUNK`] entries
    Count,
    /// a blob that doesn't parse, has a value of 0, repeats a cell and kind, or has bytes over
    Bad,
}

impl std::fmt::Display for StateError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            StateError::Full => "too many states in one chunk",
            StateError::Cell => "a state's cell is outside its chunk",
            StateError::TooBig => "a state blob is too big",
            StateError::Count => "a state blob has too many states",
            StateError::Bad => "a state blob is malformed",
        })
    }
}

/// The states of one chunk: `(cell index, kind)` to value. A value of 0 is no state, so it is
/// never stored. The cell index is `y*1024 + z*32 + x` within the chunk, as [`crate::world`] numbers
/// them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChunkStates {
    map: BTreeMap<(u16, u8), u16>,
}

impl ChunkStates {
    pub fn new() -> Self {
        Self::default()
    }

    /// The value of `kind` at cell `idx`; 0 when there is none.
    pub fn get(&self, idx: u16, kind: Kind) -> u16 {
        self.map.get(&(idx, kind as u8)).copied().unwrap_or(0)
    }

    /// Set `kind` at cell `idx` to `value`; 0 removes it. A new state past the cap is refused
    /// with [`StateError::Full`]; so is a cell past the chunk's cells.
    pub fn set(&mut self, idx: u16, kind: Kind, value: u16) -> Result<(), StateError> {
        if idx as usize >= CELLS {
            return Err(StateError::Cell);
        }
        let key = (idx, kind as u8);
        if value == 0 {
            self.map.remove(&key);
            return Ok(());
        }
        if let Some(v) = self.map.get_mut(&key) {
            *v = value;
            return Ok(());
        }
        if self.map.len() >= MAX_STATES_PER_CHUNK {
            return Err(StateError::Full);
        }
        self.map.insert(key, value);
        Ok(())
    }

    /// Remove every kind at cell `idx`; true when any was there.
    pub fn clear_cell(&mut self, idx: u16) -> bool {
        let keys: Vec<(u16, u8)> = self.map.range((idx, 0)..=(idx, u8::MAX)).map(|(k, _)| *k).collect();
        for k in &keys {
            self.map.remove(k);
        }
        !keys.is_empty()
    }

    /// How many states are held.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Every state as `(cell index, kind, value)`, in cell then kind order.
    pub fn iter(&self) -> impl Iterator<Item = (u16, Kind, u16)> + '_ {
        self.map.iter().filter_map(|(&(idx, kind), &value)| Kind::from_u8(kind).map(|k| (idx, k, value)))
    }

    /// The blob sent on the wire and kept in storage: postcard of the sorted `(cell index, kind,
    /// value)` triples. Empty when there are no states.
    pub fn encode(&self) -> Vec<u8> {
        if self.map.is_empty() {
            return Vec::new();
        }
        let entries: Vec<(u16, u8, u16)> = self.map.iter().map(|(&(idx, kind), &value)| (idx, kind, value)).collect();
        postcard::to_stdvec(&entries).expect("encode")
    }

    /// Reads a blob from [`ChunkStates::encode`], from the network or from storage, so it checks
    /// everything: at most [`MAX_STATE_BLOB`] bytes and [`MAX_STATES_PER_CHUNK`] entries, cell
    /// indices in the chunk, no value of 0, no cell and kind twice, and no bytes after the list.
    /// A kind this build doesn't know is skipped (still checked as an entry).
    pub fn decode(data: &[u8]) -> Result<ChunkStates, StateError> {
        if data.len() > MAX_STATE_BLOB {
            return Err(StateError::TooBig);
        }
        let mut out = ChunkStates::new();
        if data.is_empty() {
            return Ok(out);
        }
        // the count first, so a long list is refused before it is read
        let (count, _) = postcard::take_from_bytes::<u64>(data).map_err(|_| StateError::Bad)?;
        if count > MAX_STATES_PER_CHUNK as u64 {
            return Err(StateError::Count);
        }
        let (entries, rest) = postcard::take_from_bytes::<Vec<(u16, u8, u16)>>(data).map_err(|_| StateError::Bad)?;
        if !rest.is_empty() || entries.len() as u64 != count {
            return Err(StateError::Bad);
        }
        let mut seen = std::collections::BTreeSet::new();
        for (idx, kind, value) in entries {
            if idx as usize >= CELLS || value == 0 || !seen.insert((idx, kind)) {
                return Err(StateError::Bad);
            }
            if Kind::from_u8(kind).is_some() {
                out.map.insert((idx, kind), value);
            }
        }
        Ok(out)
    }
}

/// One state changing, as sent in [`crate::wire::ToClient::State`]. `value` 0 clears it. `kind` is
/// the raw number, so a kind this build doesn't know survives the wire and is skipped on apply.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateChange {
    pub cell: Cell,
    pub kind: u8,
    pub value: u16,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blob(entries: &[(u16, u8, u16)]) -> Vec<u8> {
        postcard::to_stdvec(&entries.to_vec()).unwrap()
    }

    #[test]
    fn kinds_have_their_numbers_and_unknown_ones_are_none() {
        assert_eq!(Kind::Burning as u8, 1);
        assert_eq!(Kind::Char as u8, 2);
        assert_eq!(Kind::Snow as u8, 3);
        assert_eq!(Kind::PlantChar as u8, 4);
        assert_eq!(Kind::Wet as u8, 5);
        assert_eq!(Kind::Charged as u8, 6);
        assert_eq!(Kind::from_u8(6), Some(Kind::Charged));
        assert_eq!(Kind::from_u8(7), None, "a kind this build doesn't know is skipped");
        for v in 0..=255u8 {
            assert_eq!(Kind::from_u8(v).is_some(), (1..=6).contains(&v), "{v}");
        }
    }

    #[test]
    fn wet_round_trips_and_an_older_reader_skips_it() {
        let mut s = ChunkStates::new();
        s.set(40, Kind::Wet, 9).unwrap();
        s.set(40, Kind::Char, 3).unwrap();
        let back = ChunkStates::decode(&s.encode()).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.get(40, Kind::Wet), 9);
        // a kind this build doesn't know (9) is skipped while the known ones around it are kept
        let blob = postcard::to_stdvec(&vec![(40u16, 5u8, 9u16), (40, 9, 1), (40, 2, 3)]).unwrap();
        let read = ChunkStates::decode(&blob).unwrap();
        assert_eq!(read.len(), 2, "the unknown kind is not kept");
        assert_eq!(read.get(40, Kind::Wet), 9);
        assert_eq!(read.get(40, Kind::Char), 3);
    }

    #[test]
    fn set_get_and_remove() {
        let mut s = ChunkStates::new();
        assert!(s.is_empty());
        s.set(5, Kind::Char, 3).unwrap();
        assert_eq!(s.get(5, Kind::Char), 3);
        assert_eq!(s.get(5, Kind::Snow), 0, "another kind at the same cell");
        assert_eq!(s.get(6, Kind::Char), 0, "another cell");
        assert_eq!(s.len(), 1);
        s.set(5, Kind::Char, 0).unwrap();
        assert_eq!(s.get(5, Kind::Char), 0);
        assert!(s.is_empty(), "a zero value is no state, so nothing is stored");
        // a cell past the chunk's cells is refused
        assert_eq!(s.set(32768, Kind::Char, 1), Err(StateError::Cell));
        assert!(s.is_empty());
    }

    #[test]
    fn the_cap_refuses_a_new_state_but_not_an_update_or_a_removal() {
        let mut s = ChunkStates::new();
        for i in 0..MAX_STATES_PER_CHUNK as u16 {
            s.set(i, Kind::Burning, 1).unwrap();
        }
        assert_eq!(s.len(), MAX_STATES_PER_CHUNK);
        assert_eq!(s.set(5000, Kind::Burning, 1), Err(StateError::Full), "the 4097th new key");
        assert_eq!(s.len(), MAX_STATES_PER_CHUNK);
        assert_eq!(s.get(5000, Kind::Burning), 0);
        // the same cell with another kind is also new
        assert_eq!(s.set(0, Kind::Snow, 1), Err(StateError::Full));
        s.set(0, Kind::Burning, 9).unwrap();
        assert_eq!(s.get(0, Kind::Burning), 9, "an update works at the cap");
        s.set(1, Kind::Burning, 0).unwrap();
        assert_eq!(s.len(), MAX_STATES_PER_CHUNK - 1);
        s.set(5000, Kind::Burning, 1).unwrap();
        assert_eq!(s.len(), MAX_STATES_PER_CHUNK);
    }

    #[test]
    fn clear_cell_takes_every_kind_at_that_cell() {
        let mut s = ChunkStates::new();
        s.set(7, Kind::Char, 1).unwrap();
        s.set(7, Kind::Snow, 2).unwrap();
        s.set(8, Kind::Char, 1).unwrap();
        assert!(s.clear_cell(7));
        assert_eq!(s.get(7, Kind::Char), 0);
        assert_eq!(s.get(7, Kind::Snow), 0);
        assert_eq!(s.get(8, Kind::Char), 1);
        assert!(!s.clear_cell(7), "nothing left there");
    }

    #[test]
    fn iterates_in_cell_then_kind_order() {
        let mut s = ChunkStates::new();
        s.set(9, Kind::Snow, 1).unwrap();
        s.set(3, Kind::Char, 2).unwrap();
        s.set(3, Kind::Burning, 5).unwrap();
        let got: Vec<(u16, Kind, u16)> = s.iter().collect();
        assert_eq!(got, vec![(3, Kind::Burning, 5), (3, Kind::Char, 2), (9, Kind::Snow, 1)]);
    }

    #[test]
    fn encode_and_decode_round_trip() {
        let mut s = ChunkStates::new();
        for i in 0..300u16 {
            s.set(i * 97 % 32768, [Kind::Burning, Kind::Char, Kind::Snow, Kind::PlantChar][i as usize % 4], i + 1).unwrap();
        }
        let bytes = s.encode();
        assert_eq!(ChunkStates::decode(&bytes).unwrap(), s);
        // deterministic: the same states give the same bytes
        assert_eq!(bytes, ChunkStates::decode(&bytes).unwrap().encode());
        // empty is empty both ways
        assert!(ChunkStates::new().encode().is_empty());
        assert!(ChunkStates::decode(&[]).unwrap().is_empty());
    }

    #[test]
    fn decode_refuses_what_it_must() {
        let big = vec![0u8; MAX_STATE_BLOB + 1];
        assert_eq!(ChunkStates::decode(&big), Err(StateError::TooBig));

        let many: Vec<(u16, u8, u16)> = (0..=MAX_STATES_PER_CHUNK as u16).map(|i| (i, 1, 1)).collect();
        assert_eq!(ChunkStates::decode(&blob(&many)), Err(StateError::Count));

        assert_eq!(ChunkStates::decode(&blob(&[(32768, 1, 1)])), Err(StateError::Bad), "cell index past the chunk");
        assert_eq!(ChunkStates::decode(&blob(&[(1, 1, 0)])), Err(StateError::Bad), "value 0");
        assert_eq!(ChunkStates::decode(&blob(&[(1, 1, 1), (1, 1, 2)])), Err(StateError::Bad), "duplicate");
        assert_eq!(ChunkStates::decode(&blob(&[(1, 9, 1), (1, 9, 2)])), Err(StateError::Bad), "duplicate unknown kind");

        let mut s = ChunkStates::new();
        s.set(4, Kind::Char, 4).unwrap();
        let mut bytes = s.encode();
        bytes.push(0);
        assert_eq!(ChunkStates::decode(&bytes), Err(StateError::Bad), "trailing bytes");
        let bytes = s.encode();
        assert_eq!(ChunkStates::decode(&bytes[..bytes.len() - 1]), Err(StateError::Bad), "truncated");
    }

    #[test]
    fn random_blobs_never_panic() {
        // xorshift, as the rest of the tree's tests use
        let mut x = 0x9e37_79b9u32;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        for _ in 0..2000 {
            let n = (next() % 64) as usize;
            let data: Vec<u8> = (0..n).map(|_| next() as u8).collect();
            let _ = ChunkStates::decode(&data);
        }
    }

    #[test]
    fn an_unknown_kind_is_skipped_not_refused() {
        let s = ChunkStates::decode(&blob(&[(1, 9, 5), (2, 2, 3)])).unwrap();
        assert_eq!(s.len(), 1, "the unknown kind is not kept");
        assert_eq!(s.get(2, Kind::Char), 3);
        assert_eq!(s.get(1, Kind::Char), 0);
    }
}
