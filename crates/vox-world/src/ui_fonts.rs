//! The UI faces (`HintStyle`: body, title, bold and icons) taken from the packs the world names.
//!
//! The bundled files load as they did. When a pack the world names lists one of the four files
//! (`fonts/<name>.ttf`, in its signed manifest, held by [`crate::files`]), its bytes become the face.
//! The font collection registers a font once, under its asset id, so a changed asset under the
//! same id would not reach the text. A pack's face therefore gets a new handle; once the collection
//! has it, every `TextFont` on the old handle is pointed at the new one, and `HintStyle` is updated
//! for text spawned later. A pack that goes away brings the bundled handle back the same way.

use bevy::asset::AssetId;
use bevy::prelude::*;
use bevy::text::{FontSource, TextFont};
use vox_core::signed_pack::{Kind, Manifest};

use crate::files;
use crate::input::hints::HintStyle;
use crate::signed_packs::{PackDriver, WorldPacks};

/// The most a font file may be, in bytes. A UI face is far smaller; a bigger file is not used.
pub const SIZE_CAP: usize = 4 << 20;

/// The bundled faces, in `HintStyle`'s field order (body, title, bold, icons). A pack lists its copy
/// in lower case; the match ignores case, so either spelling finds it.
pub const FACES: [&str; 4] = [
    "fonts/BarlowSemiCondensed-SemiBold.ttf",
    "fonts/BebasNeue-Regular.ttf",
    "fonts/BarlowSemiCondensed-Bold.ttf",
    "fonts/MaterialSymbolsRounded-Filled.ttf",
];

/// A font file a loaded pack lists: its path as the manifest gives it, and its size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub path: String,
    pub len: u64,
}

/// The font files a manifest lists (its `Font` entries under `fonts/`).
pub fn held(m: &Manifest) -> Vec<Held> {
    m.entries
        .iter()
        .filter(|e| e.kind == Kind::Font && e.path.starts_with("fonts/"))
        .map(|e| Held { path: e.path.clone(), len: e.len })
        .collect()
}

/// The pack that supplies face `want`: the first pack in `packs` (highest priority first) that lists
/// the file, compared without case. Returns that pack's index and the path to read the file by. None
/// when no pack lists it, or when the first one that does lists it above [`SIZE_CAP`]: the bundled
/// face stays in both cases.
pub fn choose(packs: &[Vec<Held>], want: &str) -> Option<(usize, String)> {
    packs
        .iter()
        .enumerate()
        .find_map(|(i, held)| held.iter().find(|h| h.path.eq_ignore_ascii_case(want)).map(|h| (i, h)))
        .filter(|(_, h)| h.len <= SIZE_CAP as u64)
        .map(|(i, h)| (i, h.path.clone()))
}

/// Whether `bytes` can be used as a face: at most [`SIZE_CAP`], an sfnt with TrueType or CFF outlines
/// (not WOFF, not a collection), a table directory that fits the file, and the tables text needs.
/// Bevy does not check a font when it loads it, so this runs first. The packs' bytes are already
/// checked against a signed manifest; this is a second check.
pub fn check(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > SIZE_CAP {
        return Err(format!("{} bytes is more than the {SIZE_CAP} allowed", bytes.len()));
    }
    let Some(head) = bytes.get(..12) else {
        return Err("too short to be a font".into());
    };
    let magic = [head[0], head[1], head[2], head[3]];
    if magic != [0, 1, 0, 0] && magic != *b"true" && magic != *b"OTTO" {
        return Err("not a TrueType or OpenType font".into());
    }
    let tables = usize::from(u16::from_be_bytes([head[4], head[5]]));
    if !(1..=64).contains(&tables) {
        return Err(format!("{tables} tables"));
    }
    let Some(dir) = bytes.get(12..12 + 16 * tables) else {
        return Err("the table directory runs past the end".into());
    };
    let mut tags: Vec<[u8; 4]> = Vec::with_capacity(tables);
    for rec in dir.as_chunks::<16>().0 {
        let tag = [rec[0], rec[1], rec[2], rec[3]];
        // u64 sums: two u32 fields cannot overflow here, so no wrap on a 32-bit wasm build
        let off = u64::from(u32::from_be_bytes([rec[8], rec[9], rec[10], rec[11]]));
        let len = u64::from(u32::from_be_bytes([rec[12], rec[13], rec[14], rec[15]]));
        if off + len > bytes.len() as u64 {
            return Err(format!("table {} runs past the end", String::from_utf8_lossy(&tag)));
        }
        tags.push(tag);
    }
    for need in [b"cmap", b"head", b"hhea", b"hmtx", b"maxp"] {
        if !tags.contains(need) {
            return Err(format!("no {} table", String::from_utf8_lossy(need)));
        }
    }
    if !tags.contains(b"glyf") && !tags.contains(b"CFF ") {
        return Err("no glyph outlines (glyf or CFF)".into());
    }
    Ok(())
}

/// The face at `key` (its path under [`files::base`], as the pack fetch wrote it), checked and made
/// into a `Font`.
fn load_face(key: &str) -> Result<Font, String> {
    let bytes = files::read(&files::base().join(key)).ok_or_else(|| "not in the files".to_string())?;
    check(&bytes)?;
    Ok(Font::from_bytes(bytes))
}

/// The swap's state: the bundled handles, what each face shows, and the faces waiting for the font
/// collection.
#[derive(Default)]
pub struct FaceSwap {
    /// the bundled handles, kept so a face can go back to its bundled file
    bundled: Option<[Handle<Font>; 4]>,
    /// the file each face shows, by its key (folder and path); None for the bundled file
    shown: [Option<String>; 4],
    /// new handles not yet in the font collection (None: that face does not change)
    pending: Option<[Option<Handle<Font>>; 4]>,
}

fn face_mut(h: &mut HintStyle, i: usize) -> &mut Handle<Font> {
    match i {
        0 => &mut h.font,
        1 => &mut h.title,
        2 => &mut h.bold,
        _ => &mut h.icons,
    }
}

/// Points every text on the font `from` at `to`. Only texts that use `from` are written, so the rest
/// are not laid out again.
fn repoint(text_fonts: &mut Query<&mut TextFont>, from: AssetId<Font>, to: &Handle<Font>) {
    for mut tf in text_fonts.iter_mut() {
        if matches!(&tf.font, FontSource::Handle(h) if h.id() == from) {
            tf.font = FontSource::Handle(to.clone());
        }
    }
}

/// Swaps the UI faces to the packs' copies, and back when a pack goes away (see the module doc).
/// Runs each frame; nothing happens until `HintStyle` exists.
pub fn swap_faces(
    mut swap: Local<FaceSwap>,
    worlds: Res<WorldPacks>,
    driver: Option<NonSendMut<PackDriver>>,
    hints: Option<ResMut<HintStyle>>,
    mut fonts: ResMut<Assets<Font>>,
    mut text_fonts: Query<&mut TextFont>,
) {
    let Some(mut hints) = hints else { return };
    if swap.bundled.is_none() {
        swap.bundled = Some([hints.font.clone(), hints.title.clone(), hints.bold.clone(), hints.icons.clone()]);
    }
    let Some(bundled) = swap.bundled.clone() else { return };

    // a swap waits until the font collection has registered each new face (it sets an alias on
    // the font when it does); the texts move only then
    if let Some(pending) = swap.pending.take() {
        let registered = |h: &Handle<Font>| fonts.get(h.id()).is_some_and(|f| !f.alias.is_empty());
        if !pending.iter().flatten().all(registered) {
            swap.pending = Some(pending);
            return;
        }
        for (i, new) in pending.into_iter().enumerate() {
            let Some(new) = new else { continue };
            let old = std::mem::replace(face_mut(&mut hints, i), new.clone());
            repoint(&mut text_fonts, old.id(), &new);
        }
        return;
    }

    let Some(driver) = driver else { return };
    // the packs the world names, highest priority first (the world's list order)
    let mut dirs = Vec::new();
    let mut lists = Vec::new();
    for u in &worlds.0 {
        if let Some((dir, m)) = driver.ready_pack(&u.name) {
            dirs.push(dir);
            lists.push(held(m));
        }
    }
    let want: [Option<String>; 4] = FACES.map(|face| {
        choose(&lists, face).and_then(|(p, path)| dirs.get(p).map(|d| format!("{d}{path}")))
    });

    let mut next: [Option<Handle<Font>>; 4] = Default::default();
    for i in 0..4 {
        if want[i] == swap.shown[i] {
            continue;
        }
        next[i] = Some(match want[i].as_deref() {
            None => bundled[i].clone(),
            Some(key) => match load_face(key) {
                Ok(font) => {
                    crate::note!("[fonts] {} from the packs: {key}", FACES[i]);
                    fonts.add(font)
                }
                // a refused file is noted once: `shown` moves on, so it is not read again
                Err(e) => {
                    crate::note!("[fonts] {key} is not used ({e}); the bundled {} stays", FACES[i]);
                    bundled[i].clone()
                }
            },
        });
        swap.shown[i] = want[i].clone();
    }
    if next.iter().any(Option::is_some) {
        swap.pending = Some(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held_of(path: &str, len: u64) -> Held {
        Held { path: path.to_string(), len }
    }

    #[test]
    fn the_first_pack_that_lists_a_face_supplies_it() {
        let packs = vec![
            vec![held_of("fonts/other.ttf", 10)],
            vec![held_of("fonts/bebasneue-regular.ttf", 20)],
            vec![held_of("fonts/bebasneue-regular.ttf", 30)],
        ];
        assert_eq!(choose(&packs, "fonts/BebasNeue-Regular.ttf"), Some((1, "fonts/bebasneue-regular.ttf".to_string())));
    }

    #[test]
    fn a_face_no_pack_lists_stays_bundled() {
        let packs = vec![vec![held_of("fonts/bebasneue-regular.ttf", 20)]];
        assert_eq!(choose(&packs, "fonts/BarlowSemiCondensed-Bold.ttf"), None);
        assert_eq!(choose(&[], "fonts/BebasNeue-Regular.ttf"), None);
    }

    #[test]
    fn an_oversized_face_stays_bundled() {
        let at_cap = vec![vec![held_of("fonts/bebasneue-regular.ttf", SIZE_CAP as u64)]];
        assert_eq!(choose(&at_cap, "fonts/BebasNeue-Regular.ttf").map(|(p, _)| p), Some(0));
        let over = vec![vec![held_of("fonts/bebasneue-regular.ttf", SIZE_CAP as u64 + 1)]];
        assert_eq!(choose(&over, "fonts/BebasNeue-Regular.ttf"), None);
    }

    #[test]
    fn a_bad_font_is_refused() {
        assert!(check(b"").is_err());
        assert!(check(b"this is plain text, not a font, and it is long enough to pass the length check").is_err());
        assert!(check(b"wOFF\0\x01\0\0\0\0\0\x0c\0\x01\0\0").is_err(), "WOFF is not used");
        let big = vec![0u8; SIZE_CAP + 1];
        assert!(check(&big).is_err(), "over the cap");
    }

    #[test]
    fn a_bundled_font_passes_and_a_cut_one_does_not() {
        let font: &[u8] = include_bytes!("../../../assets/fonts/BebasNeue-Regular.ttf");
        assert!(check(font).is_ok(), "{:?}", check(font));
        let cut = &font[..font.len() / 2];
        assert!(check(cut).is_err(), "a table that runs past the end");
    }
}
