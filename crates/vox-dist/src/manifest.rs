//! A version's manifest (`/dl/v/<id>/<platform>.json`): the files one platform's build is made of,
//! each pinned by hash, and the program the launcher starts.
//!
//! [`Manifest::parse`] takes the bytes that the index's [`PlatformRef`] pins. It checks the size
//! and hash first, then reads the JSON, then checks every rule on the version, the paths, the
//! hashes and the sizes. A manifest that passes is safe to fetch objects for.

use serde::Deserialize;

use crate::{
    Error, FILE_MAX, FILES_MAX, MANIFEST_MAX, Platform, VERSION_TOTAL_MAX, index::PlatformRef,
    is_hash, path, sha256_hex,
};

/// A platform's manifest. Unknown fields are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Manifest {
    /// Must be 1.
    pub schema: u32,
    pub version: String,
    /// The platform's name (`linux-x64`).
    pub platform: String,
    /// The program to start. It is one of `files` and is marked `exec`.
    pub entry: String,
    pub files: Vec<FileEntry>,
}

/// One file of a version, named by its hash (the launcher fetches `/dl/o/<sha256>`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FileEntry {
    /// A relative POSIX path, checked by [`path::check`].
    pub path: String,
    pub sha256: String,
    pub size: u64,
    /// Whether the file needs its execute bit set. Missing means false.
    #[serde(default)]
    pub exec: bool,
}

impl Manifest {
    /// Check `bytes` against what the index pins for this platform, then parse and check them.
    ///
    /// `version` and `platform` are the ones the index listed the manifest under; the manifest
    /// must say the same.
    pub fn parse(
        bytes: &[u8],
        expected: &PlatformRef,
        version: &str,
        platform: Platform,
    ) -> Result<Manifest, Error> {
        if bytes.len() > MANIFEST_MAX {
            return Err(Error::Limit(format!(
                "manifest is {} bytes, the limit is {MANIFEST_MAX}",
                bytes.len()
            )));
        }
        if bytes.len() as u64 != expected.size {
            return Err(Error::Invalid(format!(
                "manifest is {} bytes, the index says {}",
                bytes.len(),
                expected.size
            )));
        }
        if sha256_hex(bytes) != expected.sha256 {
            return Err(Error::Invalid(
                "manifest does not match the hash the index gives".into(),
            ));
        }
        let m: Manifest =
            serde_json::from_slice(bytes).map_err(|e| Error::Json(format!("manifest: {e}")))?;
        if m.schema != 1 {
            return Err(Error::Invalid(format!(
                "manifest has schema {}, this launcher reads 1",
                m.schema
            )));
        }
        if m.version != version {
            return Err(Error::Invalid(format!(
                "manifest is for {}, the index lists it under {version}",
                m.version
            )));
        }
        if m.platform != platform.as_str() {
            return Err(Error::Invalid(format!(
                "manifest is for {}, the index lists it under {}",
                m.platform,
                platform.as_str()
            )));
        }
        if m.files.len() > FILES_MAX {
            return Err(Error::Limit(format!(
                "manifest lists {} files, the limit is {FILES_MAX}",
                m.files.len()
            )));
        }
        for f in &m.files {
            path::check(&f.path)?;
        }
        path::check_set(m.files.iter().map(|f| f.path.as_str()))?;

        let mut total: u64 = 0;
        for f in &m.files {
            if !is_hash(&f.sha256) {
                return Err(Error::Invalid(format!(
                    "file {:?}: sha256 is not 64 lowercase hex digits",
                    f.path
                )));
            }
            if f.size > FILE_MAX {
                return Err(Error::Limit(format!(
                    "file {:?} is {} bytes, the limit is {FILE_MAX}",
                    f.path, f.size
                )));
            }
            total = total
                .checked_add(f.size)
                .ok_or_else(|| Error::Limit("the version's total size overflows".into()))?;
            if total > VERSION_TOTAL_MAX {
                return Err(Error::Limit(format!(
                    "the version is over {VERSION_TOTAL_MAX} bytes in total"
                )));
            }
        }

        match m.files.iter().find(|f| f.path == m.entry).map(|f| f.exec) {
            None => Err(Error::Invalid(format!(
                "entry {:?} is not one of the files",
                m.entry
            ))),
            Some(false) => Err(Error::Invalid(format!(
                "entry {:?} is not marked exec",
                m.entry
            ))),
            Some(true) => Ok(m),
        }
    }

    /// The sum of the files' sizes, in bytes. Saturates rather than wrapping.
    pub fn total_size(&self) -> u64 {
        self.files
            .iter()
            .fold(0u64, |t, f| t.saturating_add(f.size))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OBJ: &str = "cd00000000000000000000000000000000000000000000000000000000000002";

    /// A manifest as JSON text, with `files` given as (path, exec, size) and `entry` as the name.
    fn manifest_json(
        version: &str,
        platform: &str,
        entry: &str,
        files: &[(&str, bool, u64)],
    ) -> String {
        let list: Vec<String> = files
            .iter()
            .map(|(p, exec, size)| {
                format!(r#"{{ "path": "{p}", "sha256": "{OBJ}", "size": {size}, "exec": {exec} }}"#)
            })
            .collect();
        format!(
            r#"{{ "schema": 1, "version": "{version}", "platform": "{platform}", "entry": "{entry}",
                 "files": [{}] }}"#,
            list.join(",")
        )
    }

    /// The index's pin for `bytes`.
    fn pin(bytes: &[u8]) -> PlatformRef {
        PlatformRef {
            sha256: sha256_hex(bytes),
            size: bytes.len() as u64,
        }
    }

    fn good() -> String {
        manifest_json(
            "v0.3.0",
            "linux-x64",
            "vox-client",
            &[("vox-client", true, 98765), ("assets/a.glb", false, 10)],
        )
    }

    #[test]
    fn good_manifest_parses() {
        let bytes = good().into_bytes();
        let m = Manifest::parse(&bytes, &pin(&bytes), "v0.3.0", Platform::LinuxX64).unwrap();
        assert_eq!(m.entry, "vox-client");
        assert_eq!(m.files.len(), 2);
        assert!(!m.files[1].exec);
        assert_eq!(m.total_size(), 98775);
    }

    #[test]
    fn hash_mismatch_fails() {
        let bytes = good().into_bytes();
        let mut p = pin(&bytes);
        p.sha256 = "0".repeat(64);
        assert!(Manifest::parse(&bytes, &p, "v0.3.0", Platform::LinuxX64).is_err());
    }

    #[test]
    fn size_mismatch_fails() {
        let bytes = good().into_bytes();
        let mut p = pin(&bytes);
        p.size += 1;
        assert!(Manifest::parse(&bytes, &p, "v0.3.0", Platform::LinuxX64).is_err());
    }

    #[test]
    fn version_or_platform_mismatch_fails() {
        let bytes = good().into_bytes();
        let p = pin(&bytes);
        assert!(Manifest::parse(&bytes, &p, "v0.3.1", Platform::LinuxX64).is_err());
        assert!(Manifest::parse(&bytes, &p, "v0.3.0", Platform::WindowsX64).is_err());
    }

    #[test]
    fn entry_missing_or_not_exec_fails() {
        let missing = manifest_json(
            "v0.3.0",
            "linux-x64",
            "vox-server",
            &[("vox-client", true, 1)],
        );
        let bytes = missing.into_bytes();
        assert!(Manifest::parse(&bytes, &pin(&bytes), "v0.3.0", Platform::LinuxX64).is_err());

        let not_exec = manifest_json(
            "v0.3.0",
            "linux-x64",
            "vox-client",
            &[("vox-client", false, 1)],
        );
        let bytes = not_exec.into_bytes();
        assert!(Manifest::parse(&bytes, &pin(&bytes), "v0.3.0", Platform::LinuxX64).is_err());
    }

    #[test]
    fn exec_defaults_to_false() {
        let json = good().replace(r#", "exec": false"#, "");
        let bytes = json.into_bytes();
        let m = Manifest::parse(&bytes, &pin(&bytes), "v0.3.0", Platform::LinuxX64).unwrap();
        assert!(!m.files[1].exec && m.files[0].exec);
    }

    #[test]
    fn bad_path_in_manifest_fails() {
        for bad in ["../x", "a\\b", "CON", "a/", "vox-client/", "c:d"] {
            let json = manifest_json(
                "v0.3.0",
                "linux-x64",
                "vox-client",
                &[("vox-client", true, 1), (bad, false, 1)],
            );
            let bytes = json.into_bytes();
            let r = Manifest::parse(&bytes, &pin(&bytes), "v0.3.0", Platform::LinuxX64);
            assert!(r.is_err(), "should fail: {bad}");
        }
        // a valid extra file passes, so the loop above fails on the path alone
        let json = manifest_json(
            "v0.3.0",
            "linux-x64",
            "vox-client",
            &[("vox-client", true, 1), ("A", false, 1)],
        );
        let bytes = json.into_bytes();
        assert!(Manifest::parse(&bytes, &pin(&bytes), "v0.3.0", Platform::LinuxX64).is_ok());
    }

    #[test]
    fn case_duplicate_and_file_folder_conflict_fail() {
        for files in [
            vec![("vox-client", true, 1), ("VOX-CLIENT", false, 1)],
            vec![
                ("vox-client", true, 1),
                ("assets", false, 1),
                ("assets/a.glb", false, 1),
            ],
        ] {
            let json = manifest_json("v0.3.0", "linux-x64", "vox-client", &files);
            let bytes = json.into_bytes();
            assert!(Manifest::parse(&bytes, &pin(&bytes), "v0.3.0", Platform::LinuxX64).is_err());
        }
    }

    #[test]
    fn total_over_limit_fails() {
        // 5 GiB across five files; four of them (4 GiB) would pass.
        let five: Vec<(&str, bool, u64)> = vec![
            ("vox-client", true, FILE_MAX),
            ("a", false, FILE_MAX),
            ("b", false, FILE_MAX),
            ("c", false, FILE_MAX),
            ("d", false, FILE_MAX),
        ];
        let json = manifest_json("v0.3.0", "linux-x64", "vox-client", &five);
        let bytes = json.into_bytes();
        let err = Manifest::parse(&bytes, &pin(&bytes), "v0.3.0", Platform::LinuxX64).unwrap_err();
        assert!(matches!(err, Error::Limit(_)), "{err}");

        let four = &five[..4];
        let json = manifest_json("v0.3.0", "linux-x64", "vox-client", four);
        let bytes = json.into_bytes();
        assert!(Manifest::parse(&bytes, &pin(&bytes), "v0.3.0", Platform::LinuxX64).is_ok());
    }

    #[test]
    fn file_over_limit_fails() {
        let json = manifest_json(
            "v0.3.0",
            "linux-x64",
            "vox-client",
            &[("vox-client", true, FILE_MAX + 1)],
        );
        let bytes = json.into_bytes();
        assert!(Manifest::parse(&bytes, &pin(&bytes), "v0.3.0", Platform::LinuxX64).is_err());
    }

    #[test]
    fn bad_file_hash_fails() {
        let json = good().replacen(OBJ, "XYZ", 1);
        let bytes = json.into_bytes();
        assert!(Manifest::parse(&bytes, &pin(&bytes), "v0.3.0", Platform::LinuxX64).is_err());
    }

    #[test]
    fn too_many_files_fails() {
        let names: Vec<String> = (0..=FILES_MAX).map(|i| format!("f{i}")).collect();
        let files: Vec<(&str, bool, u64)> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), i == 0, 1))
            .collect();
        let json = manifest_json("v0.3.0", "linux-x64", "f0", &files);
        let bytes = json.into_bytes();
        let err = Manifest::parse(&bytes, &pin(&bytes), "v0.3.0", Platform::LinuxX64).unwrap_err();
        assert!(matches!(err, Error::Limit(_)), "{err}");
    }
}
