//! A script's source as a blob (see `docs/design/scripting.md`, "Script blobs").
//!
//! The blob is the source itself: UTF-8 text of at most [`MAX_SCRIPT`] bytes, with no NUL and no
//! control characters except tab, newline and carriage return. Its name is the first 16 bytes of
//! the BLAKE3 hash of those bytes, the same name zones and props use, so the same source always
//! has the same name. [`check`] runs before anything is stored or hashed, so a refused source
//! never reaches the store. Nothing here runs a script; that is the VM's job.

use std::fmt;

use crate::store::Hash;

/// Largest script source, in bytes.
pub const MAX_SCRIPT: usize = 64 * 1024;

/// Why a script's source is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptError {
    /// More than [`MAX_SCRIPT`] bytes.
    TooLarge { len: usize },
    /// Not UTF-8; `at` is the first byte that does not start a valid character.
    NotUtf8 { at: usize },
    /// A NUL, or a control character other than tab, newline and carriage return, at byte `at`.
    Control { at: usize },
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScriptError::TooLarge { len } => write!(f, "{len} bytes, more than the {MAX_SCRIPT} allowed"),
            ScriptError::NotUtf8 { at } => write!(f, "not UTF-8 at byte {at}"),
            ScriptError::Control { at } => write!(f, "control character at byte {at}"),
        }
    }
}

impl std::error::Error for ScriptError {}

/// Checks a script's source: the size, UTF-8, and no control characters but tab, newline and
/// carriage return.
pub fn check(source: &[u8]) -> Result<(), ScriptError> {
    if source.len() > MAX_SCRIPT {
        return Err(ScriptError::TooLarge { len: source.len() });
    }
    let text = std::str::from_utf8(source).map_err(|e| ScriptError::NotUtf8 { at: e.valid_up_to() })?;
    // `is_control` covers NUL and the C0 and C1 control codes; the three allowed ones are the
    // only ones a script's text needs (line ends and indentation)
    for (at, c) in text.char_indices() {
        if c.is_control() && !matches!(c, '\n' | '\t' | '\r') {
            return Err(ScriptError::Control { at });
        }
    }
    Ok(())
}

/// A script's name: the BLAKE3 hash of its bytes, as zones and props are named. Call [`check`]
/// first; the hash does not check.
pub fn hash(source: &[u8]) -> Hash {
    Hash::from_blake3(blake3::hash(source))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_check_accepts_text_with_tabs_and_line_breaks() {
        assert!(check(b"").is_ok());
        assert!(check("on_enter(function()\n\tsay('hi')\r\nend)\n".as_bytes()).is_ok());
        assert!(check("caf\u{e9} \u{2713}".as_bytes()).is_ok());
    }

    #[test]
    fn script_check_refuses_bytes_that_are_not_utf8() {
        assert_eq!(check(&[b'a', 0xff, b'b']), Err(ScriptError::NotUtf8 { at: 1 }));
    }

    #[test]
    fn script_check_refuses_nul_and_other_control_characters() {
        assert_eq!(check(b"a\0b"), Err(ScriptError::Control { at: 1 }));
        assert_eq!(check(b"a\x07b"), Err(ScriptError::Control { at: 1 }));
        assert_eq!(check(b"x\x7f"), Err(ScriptError::Control { at: 1 }));
        // U+009B, a C1 control code, is two bytes long
        assert_eq!(check("a\u{9b}b".as_bytes()), Err(ScriptError::Control { at: 1 }));
    }

    #[test]
    fn script_check_caps_the_size_in_bytes() {
        assert!(check(&vec![b'a'; MAX_SCRIPT]).is_ok());
        assert_eq!(check(&vec![b'a'; MAX_SCRIPT + 1]), Err(ScriptError::TooLarge { len: MAX_SCRIPT + 1 }));
        // two-byte characters: the cap is in bytes, not characters
        assert!(check("\u{e9}".repeat(MAX_SCRIPT / 2).as_bytes()).is_ok());
        let long = "\u{e9}".repeat(MAX_SCRIPT / 2 + 1);
        assert_eq!(check(long.as_bytes()), Err(ScriptError::TooLarge { len: long.len() }));
    }

    #[test]
    fn script_hash_is_stable_and_is_the_blake3_name_zones_use() {
        let src = b"print('hi')\n";
        assert_eq!(hash(src), hash(src));
        assert_ne!(hash(src), hash(b"print('ho')\n"));
        assert_eq!(hash(src), Hash::from_blake3(blake3::hash(src)));
        assert_eq!(hash(src).hex().len(), 32);
    }

    #[test]
    fn script_errors_say_what_is_wrong() {
        assert!(ScriptError::TooLarge { len: 70_000 }.to_string().contains("65536"));
        assert_eq!(ScriptError::Control { at: 3 }.to_string(), "control character at byte 3");
    }
}
