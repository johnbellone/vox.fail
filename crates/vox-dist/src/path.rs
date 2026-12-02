//! Paths inside a version: which relative paths a manifest may name, and which sets of them can
//! unpack onto a disk without two files landing on one name.
//!
//! The rules are the launcher's (`docs/design/launcher.md`, "Formats (as built)"). They are
//! stricter than POSIX on purpose: a version must unpack the same way on Windows, macOS and
//! Linux, so a device name, a trailing dot or a case-only clash must fail here, not depend on
//! the file system it lands on.

use std::collections::HashSet;

use crate::{Error, NAME_MAX, PATH_MAX};

fn bad(path: &str, why: &str) -> Error {
    Error::Invalid(format!("path {path:?}: {why}"))
}

/// Whether one component names a Windows device, with or without an extension, in any case.
fn is_device_name(component: &str) -> bool {
    // `split` always yields at least one item, so the fallback is never used.
    let stem = component.split('.').next().unwrap_or(component);
    // Windows drops trailing spaces from the name, so `CON .txt` is the console too.
    let stem = stem.trim_end_matches(' ').to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'))
}

/// Check one path against every rule: relative POSIX, at most 1,024 bytes, components of 1 to
/// 255 bytes, no empty, `.` or `..` component, no `\`, `:`, control character or NUL, no
/// component ending in `.` or space, and no Windows device name.
pub fn check(p: &str) -> Result<(), Error> {
    if p.is_empty() {
        return Err(bad(p, "is empty"));
    }
    if p.len() > PATH_MAX {
        return Err(bad(p, "is longer than 1,024 bytes"));
    }
    if let Some(c) = p
        .chars()
        .find(|&c| matches!(c, '\\' | ':') || c.is_control())
    {
        return Err(bad(p, &format!("has the forbidden character {c:?}")));
    }
    for name in p.split('/') {
        if name.is_empty() {
            return Err(bad(
                p,
                "has an empty component (a leading, trailing or doubled /)",
            ));
        }
        if name == "." || name == ".." {
            return Err(bad(p, "has a . or .. component"));
        }
        if name.len() > NAME_MAX {
            return Err(bad(p, "has a component longer than 255 bytes"));
        }
        if name.ends_with('.') || name.ends_with(' ') {
            return Err(bad(p, "has a component ending in a dot or a space"));
        }
        if is_device_name(name) {
            return Err(bad(p, "has a Windows device name"));
        }
    }
    Ok(())
}

/// Check a whole set of paths together. Each path must already pass [`check`].
///
/// Refused: two paths equal ignoring case (`Vox` and `vox`), and a path that is both a file and
/// a folder (`a` and `a/b`), in either case.
pub fn check_set<'a>(paths: impl IntoIterator<Item = &'a str>) -> Result<(), Error> {
    let mut lower = Vec::new();
    let mut seen = HashSet::new();
    for p in paths {
        let l = p.to_lowercase();
        if !seen.insert(l.clone()) {
            return Err(bad(p, "is listed twice (names differ only in case)"));
        }
        lower.push(l);
    }
    for l in &lower {
        // Every folder above this path must not also be a path of its own.
        for (i, _) in l.match_indices('/') {
            if seen.contains(&l[..i]) {
                return Err(bad(l, "is both a file and a folder"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn good_paths() {
        let max_name = "a".repeat(255);
        let max_path = format!("{}b", "d/".repeat(500));
        for p in [
            "vox-client",
            "assets/models/a.glb",
            "Vox.app/Contents/MacOS/vox-client",
            "a.b",
            ".hidden",
            "a..b",
            "CONSOLE.txt",
            "com10.txt",
            "lpt0",
            "data/Lpt.bin",
            max_name.as_str(),
            max_path.as_str(),
        ] {
            assert!(check(p).is_ok(), "should pass: {p:?}");
        }
        assert_eq!(max_path.len(), 1001);
    }

    #[test]
    fn bad_paths() {
        let long_name = "a".repeat(256);
        let long_path = format!("{}b", "a/".repeat(600));
        for p in [
            "",
            "..",
            ".",
            "a/../b",
            "a/./b",
            "../up",
            "/abs",
            "a/",
            "a//b",
            "a\\b",
            "c:x",
            "a:b",
            "a\0b",
            "a\u{7}b",
            "a\nb",
            "a.",
            "a ",
            "a/b. ",
            "a. /b",
            "CON",
            "con.txt",
            "com1.txt",
            "LPT9",
            "Prn",
            "NUL.dat",
            "aux",
            "COM5 .txt",
            "lpt9.tar.gz",
            long_name.as_str(),
            long_path.as_str(),
        ] {
            assert!(check(p).is_err(), "should fail: {p:?}");
        }
    }

    #[test]
    fn sets() {
        assert!(check_set(["a", "ab", "a-b/c", "a-b/d"]).is_ok());
        assert!(check_set(["vox-client", "assets/x", "assets/y.glb"]).is_ok());
        assert!(check_set(["Vox", "vox"]).is_err());
        assert!(check_set(["ÉTÉ.txt", "été.txt"]).is_err());
        assert!(check_set(["a", "a/b"]).is_err());
        assert!(check_set(["a/b", "A"]).is_err());
        assert!(check_set(["x/Y/z", "x/y"]).is_err());
    }
}
