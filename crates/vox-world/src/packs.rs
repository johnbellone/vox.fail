//! Choosing the pack entries this client uses: from a pack's manifest, only the files a device
//! at this texture size and GPU format draws, and only the kinds the client has a decoder for.
//!
//! Nothing here reads a file or touches the network. The fetch (step R4.4) asks [`select`] or
//! [`texture_entries`] which entries to get, and fetches those alone
//! (docs/design/resource-packs.md, section 9).

use vox_core::pack::{Entry, Kind, Manifest};

use crate::materials::{PackFormat, effective_px};

/// The kinds this client reads from a pack. `shapes`, `reactions` and `materials` are not built
/// yet (resource-packs.md, section 2), so no decoder for them exists and no entry of those kinds
/// is fetched.
pub const USED_KINDS: [Kind; 8] = [
    Kind::Blocks,
    Kind::Texture,
    Kind::Prop,
    Kind::Model,
    Kind::Sound,
    Kind::Font,
    Kind::Image,
    Kind::Data,
];

/// The entries of `m` this client uses for `kind`.
///
/// For [`Kind::Texture`] only the entries at `px` whose tag is `ktx2-<format>` (`format` is the
/// bare name, such as `bc`) are kept; without both, none are. Other kinds return every entry of
/// that kind, `px` and `format` ignored. A kind the client does not use gives none.
pub fn select<'a>(m: &'a Manifest, kind: Kind, px: Option<u32>, format: Option<&str>) -> Vec<&'a Entry> {
    if !USED_KINDS.contains(&kind) {
        return Vec::new();
    }
    m.entries
        .iter()
        .filter(|e| e.kind == kind)
        .filter(|e| match kind {
            Kind::Texture => match (px, format) {
                // the tag is `ktx2-` and the format name; strip_prefix avoids building a string per entry
                (Some(px), Some(f)) => e.px as u32 == px && e.format.strip_prefix("ktx2-") == Some(f),
                _ => false,
            },
            _ => true,
        })
        .collect()
}

/// The texture entries for a device that draws at `px` in `fmt`. The size is the one the device
/// actually draws ([`effective_px`]: raw is capped), so a request for 1024 raw gets the 256 raw set.
pub fn texture_entries(m: &Manifest, px: u32, fmt: PackFormat) -> Vec<&Entry> {
    select(m, Kind::Texture, Some(effective_px(px, fmt)), Some(fmt.as_str()))
}

#[cfg(test)]
mod select {
    use super::*;

    /// A manifest with the four sizes in four formats (`bc`, `astc`, `etc2`, `raw`), one texture
    /// per size and format, plus one entry of each used and unused kind.
    fn manifest() -> Manifest {
        let mut entries = Vec::new();
        for (px, fmt) in [(128u16, "bc"), (256, "bc"), (512, "bc"), (1024, "bc")]
            .into_iter()
            .chain([(128, "astc"), (256, "astc"), (512, "astc"), (1024, "astc")])
            .chain([(128, "etc2"), (256, "etc2"), (512, "etc2"), (1024, "etc2")])
            .chain([(128, "raw"), (256, "raw"), (512, "raw"), (1024, "raw")])
        {
            entries.push(entry(&format!("textures/colour.{px}.{fmt}.ktx2"), Kind::Texture, &format!("ktx2-{fmt}"), px));
        }
        entries.push(entry("data/blocks.json", Kind::Blocks, "json", 0));
        entries.push(entry("shapes/cube.json", Kind::Shapes, "json", 0));
        entries.push(entry("reactions/fire.json", Kind::Reactions, "json", 0));
        entries.push(entry("materials/index.json", Kind::Materials, "json", 0));
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Manifest {
            format: vox_core::pack::FORMAT,
            name: "vox-textures".into(),
            version: 1,
            publisher: [7; 32],
            depends: Vec::new(),
            entries,
            mirrors: Vec::new(),
        }
    }

    fn entry(path: &str, kind: Kind, format: &str, px: u16) -> Entry {
        Entry { path: path.into(), kind, format: format.into(), px, len: 1, hash: [0; 32] }
    }

    #[test]
    fn asking_for_256_bc_gives_only_that() {
        let m = manifest();
        let got = select(&m, Kind::Texture, Some(256), Some("bc"));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].path, "textures/colour.256.bc.ktx2");
        // the same through the device's size and format
        let via = texture_entries(&m, 256, PackFormat::Bc);
        assert_eq!(via.len(), 1);
        assert_eq!(via[0].path, "textures/colour.256.bc.ktx2");
    }

    #[test]
    fn texture_needs_both_px_and_format() {
        let m = manifest();
        assert!(select(&m, Kind::Texture, None, Some("bc")).is_empty());
        assert!(select(&m, Kind::Texture, Some(256), None).is_empty());
        assert!(select(&m, Kind::Texture, Some(300), Some("bc")).is_empty());
        assert_eq!(select(&m, Kind::Texture, Some(256), Some("astc")).len(), 1);
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn raw_is_capped_on_native() {
        // raw is drawn at most at 256 on native (materials::effective_px), so 1024 raw gives the 256 set
        let m = manifest();
        let got = texture_entries(&m, 1024, PackFormat::Raw);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].path, "textures/colour.256.raw.ktx2");
    }

    #[test]
    fn kind_the_client_has_no_use_for_gives_none() {
        let m = manifest();
        assert!(select(&m, Kind::Shapes, None, None).is_empty());
        assert!(select(&m, Kind::Reactions, None, None).is_empty());
        assert!(select(&m, Kind::Materials, None, None).is_empty());
    }

    #[test]
    fn used_kinds_return_all_their_entries() {
        let m = manifest();
        let got = select(&m, Kind::Blocks, None, None);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].path, "data/blocks.json");
    }
}
