//! The link between two neighbouring world servers (ADR 0005, step 2): its messages and the
//! proofs that both ends know the world secret.
//!
//! Worlds that meet (atlas tiles side by side, the two ends of a doorway) keep a WebSocket
//! between them. The world whose id sorts lower dials ([`Hail`]); the other listens
//! ([`Answer`]). The handshake:
//!
//! 1. dialler: `Hello { protocol, from, nonce }`
//! 2. listener: `Challenge { world, nonce, proof }`, the proof made over the dialler's nonce, so
//!    a listener that doesn't know the secret can't pass and the dialler never offers its own
//!    proof to it;
//! 3. dialler: `Proof { proof }`, made over the listener's nonce (so an old one can't be replayed);
//! 4. listener: `Linked`. Then `Ping` / `Pong` every few seconds.
//!
//! Once linked, both ends may send a [`Border`]: the edited chunks near their shared edge.
//!
//! The secret itself never goes over the link: each proof is a keyed BLAKE3 hash of the side,
//! the nonce and both world ids, under a key derived from the secret.
//!
//! Postcard like [`crate::wire`]. Everything that arrives is untrusted: messages are capped in
//! size, world ids in length and characters, and decoding errors are answers, never panics.

use serde::{Deserialize, Serialize};

/// The link protocol's version; a hello with another is refused. 2 adds [`Border`].
pub const LINK_PROTOCOL: u32 = 2;
/// The longest world id a link names (as vox-host's ids).
pub const MAX_WORLD_ID: usize = 64;
/// The largest link message taken (a hello is under 120 bytes; a goodbye's reason is capped).
/// Only a [`Border`] may be longer.
pub const MAX_LINK_MESSAGE: usize = 1024;
/// The most chunks one [`Border`] names.
pub const MAX_BORDER_CHUNKS: usize = 64;
/// The largest message taken at all: a [`Border`] of up to [`MAX_BORDER_CHUNKS`] chunks.
pub const MAX_BORDER_MESSAGE: usize = 4 << 20;
/// The longest reason a goodbye gives.
pub const MAX_WHY: usize = 200;

/// What the dialling world sends.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum Hail {
    /// the first message: the link protocol, the dialler's world id and a fresh nonce
    Hello { protocol: u32, from: String, nonce: [u8; 32] },
    /// the dialler's proof, over the listener's nonce
    Proof { proof: [u8; 32] },
    /// still here (`t` is the dialler's own clock, echoed back)
    Ping { t: u64 },
    /// edited chunks near the shared edge (once linked)
    Border(Border),
}

/// What the listening world answers.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum Answer {
    /// the listener's world id, its own fresh nonce, and its proof over the dialler's nonce
    Challenge { world: String, nonce: [u8; 32], proof: [u8; 32] },
    /// both proofs checked: the link is up
    Linked,
    /// the answer to a ping, with its `t`
    Pong { t: u64 },
    /// refused or closing, and why; the link is closed after it
    Bye { why: String },
    /// edited chunks near the shared edge (once linked)
    Border(Border),
}

/// Edited chunks near a shared edge, from one tile to its neighbour. Keys are in map chunk
/// coordinates (the tile's origin in chunks, `tile * 32`, plus the chunk's own key in that
/// tile), not the sender's own, so the receiver converts them into its own frame and the
/// sender speaks only for its own tile.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Border {
    /// the sender's tile
    pub from: [i32; 2],
    pub chunks: Vec<BorderChunk>,
}

/// One edited chunk in a [`Border`].
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct BorderChunk {
    /// the chunk in map chunk coordinates
    pub key: [i32; 3],
    pub version: u32,
    /// `Chunk::encode`; empty when the chunk was emptied
    pub data: Vec<u8>,
}

/// Which end a proof is made by: the two ends' proofs differ even over the same nonce, so one
/// can't be sent back as the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Listener,
    Dialler,
}

/// A world id a link may name: lower-case letters, digits, `-` and `_`, 1 to 64 of them.
pub fn valid_world(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_WORLD_ID && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// The proof `side` gives: a keyed hash, under a key derived from the world secret, of the side,
/// the other end's nonce, the prover's world id and the other's. Each id is preceded by its
/// length, so ("ab", "c") and ("a", "bc") hash apart.
pub fn proof(secret: &str, side: Side, nonce: &[u8; 32], own: &str, other: &str) -> [u8; 32] {
    let key = blake3::derive_key("vox.fail neighbour link v1", secret.as_bytes());
    let mut m = Vec::with_capacity(16 + 32 + own.len() + other.len());
    m.extend_from_slice(match side {
        Side::Listener => b"listener",
        Side::Dialler => b"dialler\0",
    });
    m.extend_from_slice(nonce);
    for id in [own, other] {
        m.extend_from_slice(&(id.len() as u64).to_le_bytes());
        m.extend_from_slice(id.as_bytes());
    }
    *blake3::keyed_hash(&key, &m).as_bytes()
}

/// Is `given` the proof expected? Compared in time that doesn't depend on where they differ.
pub fn same(given: &[u8; 32], expected: &[u8; 32]) -> bool {
    given.iter().zip(expected).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

pub fn encode<T: Serialize>(m: &T) -> Vec<u8> {
    crate::wire::encode(m)
}

/// Only a [`Border`] may be longer than [`MAX_LINK_MESSAGE`]; a border is checked by
/// [`check_border`] after it decodes. Other messages are size-capped after decoding too, so a
/// padded message decodes as what it is and is then refused by its length.
const TOO_LONG: &str = "too long for a link message";

/// A border's untrusted parts: at most [`MAX_BORDER_CHUNKS`] chunks, and each non-empty one must
/// decode as a chunk (an empty one means the chunk was emptied and has no data).
fn check_border(b: &Border) -> Result<(), String> {
    if b.chunks.len() > MAX_BORDER_CHUNKS {
        return Err("too many chunks in a border".into());
    }
    for c in &b.chunks {
        if !c.data.is_empty() && crate::world::Chunk::decode(&c.data, c.version).is_err() {
            return Err("a border chunk does not decode".into());
        }
    }
    Ok(())
}

/// A dialler's message, from the network: size-capped, and the hello's world id checked.
/// Postcard's tag for `Hail::Border` and `Answer::Border` (their variant index): checked before
/// decoding a long message. A test holds them to the enums.
const HAIL_BORDER_TAG: u8 = 3;
const ANSWER_BORDER_TAG: u8 = 4;

/// A dialler's message, from the network. Before a link is proved its end should refuse anything
/// over [`MAX_LINK_MESSAGE`] itself (a Border is for linked neighbours only); senders split a
/// border by bytes as well as by count, since 64 busy chunks can be over [`MAX_BORDER_MESSAGE`].
pub fn decode_hail(b: &[u8]) -> Result<Hail, String> {
    if b.len() > MAX_BORDER_MESSAGE {
        return Err(TOO_LONG.into());
    }
    // only a Border may be long: refused by its tag before anything is decoded (postcard writes
    // the variant first, as one byte for these few variants)
    if b.len() > MAX_LINK_MESSAGE && b.first() != Some(&HAIL_BORDER_TAG) {
        return Err(TOO_LONG.into());
    }
    let h: Hail = crate::wire::decode(b)?;
    if !matches!(h, Hail::Border(_)) && b.len() > MAX_LINK_MESSAGE {
        return Err(TOO_LONG.into());
    }
    if let Hail::Hello { from, .. } = &h
        && !valid_world(from)
    {
        return Err("not a world id".into());
    }
    if let Hail::Border(border) = &h {
        check_border(border)?;
    }
    Ok(h)
}

/// A listener's message, from the network: size-capped, the challenge's world id checked and a
/// goodbye's reason cut to [`MAX_WHY`] without control characters.
pub fn decode_answer(b: &[u8]) -> Result<Answer, String> {
    if b.len() > MAX_BORDER_MESSAGE {
        return Err(TOO_LONG.into());
    }
    if b.len() > MAX_LINK_MESSAGE && b.first() != Some(&ANSWER_BORDER_TAG) {
        return Err(TOO_LONG.into());
    }
    let a: Answer = crate::wire::decode(b)?;
    if !matches!(a, Answer::Border(_)) && b.len() > MAX_LINK_MESSAGE {
        return Err(TOO_LONG.into());
    }
    match a {
        Answer::Challenge { world, .. } if !valid_world(&world) => Err("not a world id".into()),
        Answer::Bye { why } => Ok(Answer::Bye { why: why.chars().filter(|c| !c.is_control()).take(MAX_WHY).collect() }),
        Answer::Border(border) => {
            check_border(&border)?;
            Ok(Answer::Border(border))
        }
        a => Ok(a),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn border_tags_are_the_variants() {
        let b = Border { from: [0, 0], chunks: vec![] };
        assert_eq!(encode(&Hail::Border(b.clone()))[0], HAIL_BORDER_TAG);
        assert_eq!(encode(&Answer::Border(b))[0], ANSWER_BORDER_TAG);
    }

    /// A border of two chunks: one with a few edited blocks, one emptied.
    fn sample_border() -> Border {
        let mut c = crate::world::Chunk::filled(0);
        c.set([1, 2, 3], 4);
        c.set([30, 0, 31], 9);
        Border {
            from: [-1, 2],
            chunks: vec![BorderChunk { key: [-32, 64, 5], version: c.version, data: c.encode() }, BorderChunk { key: [-31, 64, 5], version: 3, data: Vec::new() }],
        }
    }

    #[test]
    fn round_trips() {
        let hails = [Hail::Hello { protocol: LINK_PROTOCOL, from: "atlas-earth-0-0".into(), nonce: [7; 32] }, Hail::Proof { proof: [1; 32] }, Hail::Ping { t: 12345 }, Hail::Border(sample_border())];
        for h in hails {
            assert_eq!(decode_hail(&encode(&h)).unwrap(), h);
        }
        let answers = [
            Answer::Challenge { world: "yard".into(), nonce: [2; 32], proof: [3; 32] },
            Answer::Linked,
            Answer::Pong { t: 9 },
            Answer::Bye { why: "not a neighbour".into() },
            Answer::Border(sample_border()),
        ];
        for a in answers {
            assert_eq!(decode_answer(&encode(&a)).unwrap(), a);
        }
    }

    #[test]
    fn the_handshake_checks_out_only_with_the_secret() {
        let (dn, ln) = ([5u8; 32], [6u8; 32]);
        // the listener proves over the dialler's nonce; the dialler checks with its own secret
        let p = proof("s3cret", Side::Listener, &dn, "yard", "void");
        assert!(same(&p, &proof("s3cret", Side::Listener, &dn, "yard", "void")));
        // another secret, another nonce, the other side, or the ids swapped: no match
        assert!(!same(&p, &proof("s3creT", Side::Listener, &dn, "yard", "void")));
        assert!(!same(&p, &proof("s3cret", Side::Listener, &ln, "yard", "void")));
        assert!(!same(&p, &proof("s3cret", Side::Dialler, &dn, "yard", "void")));
        assert!(!same(&p, &proof("s3cret", Side::Listener, &dn, "void", "yard")));
        // ids are length-prefixed, so their boundary counts
        assert!(!same(&proof("s", Side::Dialler, &ln, "ab", "c"), &proof("s", Side::Dialler, &ln, "a", "bc")));
        let mut wrong = p;
        wrong[31] ^= 1;
        assert!(!same(&wrong, &p));
    }

    #[test]
    fn untrusted_messages_are_refused() {
        let long = "a".repeat(MAX_WORLD_ID + 1);
        assert!(decode_hail(&encode(&Hail::Hello { protocol: LINK_PROTOCOL, from: long.clone(), nonce: [0; 32] })).is_err());
        assert!(decode_hail(&encode(&Hail::Hello { protocol: LINK_PROTOCOL, from: "Void/..".into(), nonce: [0; 32] })).is_err());
        assert!(decode_hail(&encode(&Hail::Hello { protocol: LINK_PROTOCOL, from: String::new(), nonce: [0; 32] })).is_err());
        assert!(decode_answer(&encode(&Answer::Challenge { world: long, nonce: [0; 32], proof: [0; 32] })).is_err());
        assert!(decode_hail(&vec![0u8; MAX_LINK_MESSAGE + 1]).is_err());
        assert!(decode_hail(&[0xff, 0xff, 0xff]).is_err());
        assert!(decode_answer(&[]).is_err());
        // a goodbye's reason is cut short and cleaned
        let why = format!("{}\n{}", "x".repeat(10), "y".repeat(500));
        let Answer::Bye { why } = decode_answer(&encode(&Answer::Bye { why })).unwrap() else { panic!() };
        assert_eq!(why.chars().count(), MAX_WHY);
        assert!(!why.contains('\n'));
    }

    #[test]
    fn a_border_takes_up_to_64_chunks_and_no_more() {
        let chunk = |i: i32| BorderChunk { key: [i, 0, 0], version: 0, data: Vec::new() };
        let border = |n: i32| Border { from: [0, 0], chunks: (0..n).map(chunk).collect() };
        assert!(decode_hail(&encode(&Hail::Border(border(64)))).is_ok());
        assert!(decode_answer(&encode(&Answer::Border(border(64)))).is_ok());
        assert!(decode_hail(&encode(&Hail::Border(border(65)))).is_err());
        assert!(decode_answer(&encode(&Answer::Border(border(65)))).is_err());
    }

    #[test]
    fn a_garbled_border_chunk_is_refused() {
        // a run of length zero, and a chunk that is short of its blocks
        for data in [vec![0u8, 0u8], vec![1u8, 0u8]] {
            let mut b = sample_border();
            b.chunks[0].data = data;
            assert!(decode_hail(&encode(&Hail::Border(b.clone()))).is_err());
            assert!(decode_answer(&encode(&Answer::Border(b))).is_err());
        }
    }

    #[test]
    fn a_border_may_be_longer_than_a_link_message_but_nothing_else_may() {
        // a chunk with many scattered edits: its border is well over a link message
        let mut busy = crate::world::Chunk::filled(0);
        for i in (0..(32 * 32 * 32) as i32).step_by(7) {
            busy.set([i % 32, (i / 32) % 32, i / 1024], 3);
        }
        let big = Border { from: [0, 0], chunks: vec![BorderChunk { key: [0, 0, 0], version: busy.version, data: busy.encode() }] };
        let wire = encode(&Hail::Border(big.clone()));
        assert!(wire.len() > MAX_LINK_MESSAGE);
        assert_eq!(decode_hail(&wire).unwrap(), Hail::Border(big.clone()));
        assert_eq!(decode_answer(&encode(&Answer::Border(big.clone()))).unwrap(), Answer::Border(big));

        // a ping padded past a link message is refused, though it decodes
        let mut padded = encode(&Hail::Ping { t: 1 });
        padded.resize(MAX_LINK_MESSAGE + 1, 0);
        assert!(decode_hail(&padded).is_err());
        assert!(decode_answer(&padded).is_err());
        // and so is a goodbye that is too long, before its reason is cut
        let bye = encode(&Answer::Bye { why: "x".repeat(MAX_LINK_MESSAGE) });
        assert!(bye.len() > MAX_LINK_MESSAGE);
        assert!(decode_answer(&bye).is_err());
        // over the largest message: refused before any decoding
        assert!(decode_hail(&vec![0u8; MAX_BORDER_MESSAGE + 1]).is_err());
    }
}
