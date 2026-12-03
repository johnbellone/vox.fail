//! The launch code the desktop client keeps between starts, and the `vox://login/<code>` link that
//! hands one over without a terminal.
//!
//! A launch code is a sign-in token (`vox_core::auth`: `v1.<claims>.<signature>`), good for a day.
//! A `vox://login/<code>` link on the command line hands one over (the site no longer makes these
//! links: the desktop launcher owns `vox://`, ADR 0007, but a link passed by hand still works). A code given by `--token` or `VOX_TOKEN` is
//! saved in `launch-code.txt` in the player's folder, so a Start menu or dock launch with no
//! argument still signs in until the code runs out. The exception is `VOX_TOKEN` with
//! `VOX_TOKEN_NOSAVE=1` (`nosave`), which is how the desktop launcher passes its codes
//! (docs/design/launcher.md): that code is used for that start only and not saved, as a link's is.
//! A code that came in by a link is used for that start only and is not saved: any web page can
//! open such a link, so a saved one would let a page replace the player's own sign-in. The file is
//! private to the player (mode 0600 on Unix), and no code is ever written to the log.
//!
//! Only the client's own folder is read: the saved code is checked for its characters, its length
//! and its expiry (`vox_core::auth::peek` does not check the signature; the world does).

use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use vox_core::auth;

/// The longest launch code taken: a day's token is a few hundred bytes, so this is generous.
pub const MAX_LEN: usize = 4096;

/// The file in the player's folder that holds the saved code.
const FILE: &str = "launch-code.txt";

/// Whether `s` is a code the client takes: letters, digits, `.`, `_`, `~` and `-` (the characters
/// of base64url and the token's `.` separators), at most [`MAX_LEN`] bytes. Anything else, such as
/// a percent escape or a space, is refused rather than decoded.
fn charset_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_LEN && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'-'))
}

/// The code in a `vox://login/<code>` or `vox://login?token=<code>` link, or `None` for anything
/// else (another scheme, another host, or a code with characters the client does not take).
pub fn parse_launch_url(arg: &str) -> Option<String> {
    let rest = arg.trim().strip_prefix("vox://login")?;
    let code = rest.strip_prefix('/').or_else(|| rest.strip_prefix("?token="))?;
    charset_ok(code).then(|| code.to_string())
}

/// Where the saved code is kept, in the player's folder `dir`.
pub fn code_file(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

/// Whether `VOX_TOKEN_NOSAVE` (its value, if set) asks for the code in `VOX_TOKEN` to be used for
/// this start only. Only a `1` (after trimming) counts, so an empty or other value keeps the save.
pub fn nosave(v: Option<&str>) -> bool {
    v.is_some_and(|v| v.trim() == "1")
}

/// The seconds since 1970 now. The client is a program, not shared rules, so the clock is read here.
pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Whether `code` is still good at `now_unix`: `Ok` with the name it signs in as, or `Err` with
/// why not. The reason never includes the code, so it can go in the log.
pub fn check(code: &str, now_unix: u64) -> Result<String, &'static str> {
    let code = code.trim();
    if !charset_ok(code) {
        return Err("is not one this client can read");
    }
    let claims = auth::peek(code).ok_or("is not one this client can read")?;
    if now_unix < claims.expires { Ok(claims.name) } else { Err("has expired") }
}

/// A launch code the client was handed for this start: where it came from (for the log), the code,
/// and whether it came in by a link (used for this start only, never saved).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handed {
    pub source: &'static str,
    pub code: String,
    pub link: bool,
}

/// The first of `handed` still good at `now_unix`, with the name it signs in as. Each refused code
/// adds a plain note to `notes` (its source and the reason, never the code), and the search goes on
/// to the next one.
pub fn first_good(handed: &[Handed], now_unix: u64, notes: &mut Vec<String>) -> Option<(Handed, String)> {
    for h in handed {
        match check(&h.code, now_unix) {
            Ok(name) => return Some((h.clone(), name)),
            Err(why) => notes.push(format!("[launch] the launch code from {} {why}; ignoring it", h.source)),
        }
    }
    None
}

/// The saved code, if the file holds one that is still good at `now_unix`. A missing, unreadable,
/// oversized or garbled file gives `None`, and so does a code past its expiry.
pub fn load_saved(dir: &Path, now_unix: u64) -> Option<String> {
    // read at most one byte past the cap: a huge file is refused, not read whole
    let mut text = String::new();
    std::fs::File::open(code_file(dir)).ok()?.take(MAX_LEN as u64 + 1).read_to_string(&mut text).ok()?;
    let code = text.trim();
    check(code, now_unix).ok().map(|_| code.to_string())
}

/// Saves `token` as the code for the next start. Refuses anything the client would not take. The
/// token is not in the error text, so a log line that names the error never shows it.
///
/// The code is written to a new temporary file in the same folder and renamed over the saved one.
/// The temporary file is made with `create_new`, so nothing already at that name (a symlink, say)
/// is written through, and it is private from the start (mode 0600 on Unix). The rename replaces
/// the directory entry, so a symlink at the saved path is replaced, not followed, and a crash
/// leaves either the old code or the new one, never a half-written file.
pub fn save(dir: &Path, token: &str) -> io::Result<()> {
    let token = token.trim();
    if !charset_ok(token) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a launch code"));
    }
    let target = code_file(dir);
    let tmp = dir.join(format!(".{FILE}.{}.tmp", std::process::id()));
    // a leftover from an earlier run of this process id; removing it does not follow a link
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    // Windows: nothing is set here, so the file takes the folder's ACL. For %APPDATA% that is the
    // per-user one.
    let written = options.open(&tmp).and_then(|mut file| {
        file.write_all(token.as_bytes())?;
        file.sync_all()
    });
    let result = written.and_then(|()| std::fs::rename(&tmp, &target));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Saves `token` for the next start and logs the outcome (never the code itself).
pub fn remember(dir: &Path, token: &str) {
    match save(dir, token) {
        Ok(()) => vox_world::note!("[launch] saved the launch code for the next start"),
        Err(e) => vox_world::note!("[launch] could not save the launch code: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A token signed for `expires`, with the same shape the directory gives.
    fn token(expires: u64) -> String {
        let key = auth::key_from_seed([7; 32]);
        let claims = auth::Claims {
            account: 1,
            name: "Sam".into(),
            character: auth::Character::default(),
            issued: expires.saturating_sub(auth::LIFETIME),
            expires,
        };
        auth::sign(&claims, &key)
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vox-launch-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn handed(source: &'static str, code: &str, link: bool) -> Handed {
        Handed { source, code: code.to_string(), link }
    }

    #[test]
    fn only_a_one_asks_for_no_save() {
        assert!(!nosave(None));
        assert!(!nosave(Some("")));
        assert!(!nosave(Some("0")));
        assert!(!nosave(Some("true")));
        assert!(nosave(Some("1")));
        assert!(nosave(Some(" 1 ")));
    }

    #[test]
    fn both_link_forms_give_the_code() {
        assert_eq!(parse_launch_url("vox://login/v1.abc-_~.def").as_deref(), Some("v1.abc-_~.def"));
        assert_eq!(parse_launch_url("vox://login?token=v1.abc.def").as_deref(), Some("v1.abc.def"));
        assert_eq!(parse_launch_url("  vox://login/v1.a.b  ").as_deref(), Some("v1.a.b"));
    }

    #[test]
    fn percent_escapes_spaces_and_other_characters_are_refused() {
        assert_eq!(parse_launch_url("vox://login/v1.a%2Fb.c"), None);
        assert_eq!(parse_launch_url("vox://login/v1.a%20b"), None);
        assert_eq!(parse_launch_url("vox://login/v1.a b"), None);
        assert_eq!(parse_launch_url("vox://login/v1.a/b"), None);
        assert_eq!(parse_launch_url("vox://login/v1.a?x=1"), None);
        assert_eq!(parse_launch_url("vox://login?token=v1.a&x=1"), None);
        assert_eq!(parse_launch_url("vox://login/"), None);
        assert_eq!(parse_launch_url("vox://login?token="), None);
    }

    #[test]
    fn a_code_longer_than_the_cap_is_refused_and_one_at_the_cap_is_kept() {
        let at_cap = format!("v1.{}", "a".repeat(MAX_LEN - 3));
        assert_eq!(at_cap.len(), MAX_LEN);
        assert_eq!(parse_launch_url(&format!("vox://login/{at_cap}")).as_deref(), Some(at_cap.as_str()));
        let over = format!("{at_cap}a");
        assert_eq!(parse_launch_url(&format!("vox://login/{over}")), None);
    }

    #[test]
    fn other_schemes_and_hosts_are_refused() {
        assert_eq!(parse_launch_url("https://login/v1.a.b"), None);
        assert_eq!(parse_launch_url("vox://logout/v1.a.b"), None);
        assert_eq!(parse_launch_url("vox://loginx/v1.a.b"), None);
        assert_eq!(parse_launch_url("vox://login.evil/v1.a.b"), None);
        assert_eq!(parse_launch_url("--token"), None);
        assert_eq!(parse_launch_url("v1.a.b"), None);
    }

    #[test]
    fn a_code_is_good_until_its_expiry_and_says_whose_it_is() {
        let t = token(1_800_000_000);
        assert_eq!(check(&t, 1_799_999_999).as_deref(), Ok("Sam"));
        assert_eq!(check(&format!("  {t}\n"), 1_799_999_999).as_deref(), Ok("Sam"));
        assert_eq!(check(&t, 1_800_000_000), Err("has expired"));
        assert_eq!(check("v1.a.b", 0), Err("is not one this client can read"));
        assert_eq!(check("v1.a b", 0), Err("is not one this client can read"));
    }

    #[test]
    fn first_good_takes_the_first_code_still_good_and_notes_each_refused_one() {
        let good = token(1_800_000_000);
        let old = token(1_700_000_000);
        let now = 1_750_000_000;
        // a flag code that has expired falls through to the next one
        let mut notes = Vec::new();
        let got = first_good(&[handed("--token", &old, false), handed("VOX_TOKEN", &good, false)], now, &mut notes);
        assert_eq!(got, Some((handed("VOX_TOKEN", &good, false), "Sam".to_string())));
        assert_eq!(notes, vec!["[launch] the launch code from --token has expired; ignoring it".to_string()]);
        // the notes never carry the code
        assert!(notes.iter().all(|n| !n.contains(&old)));
    }

    #[test]
    fn a_link_code_is_used_but_flagged_as_not_to_be_saved() {
        let good = token(1_800_000_000);
        let mut notes = Vec::new();
        let got = first_good(&[handed("a link", &good, true)], 0, &mut notes);
        assert_eq!(got, Some((handed("a link", &good, true), "Sam".to_string())));
        assert!(got.unwrap().0.link);
        assert!(notes.is_empty());
    }

    #[test]
    fn an_expired_link_code_gives_nothing_and_a_note_without_the_code() {
        let old = token(1_700_000_000);
        let mut notes = Vec::new();
        assert_eq!(first_good(&[handed("a link", &old, true)], 1_750_000_000, &mut notes), None);
        assert_eq!(notes, vec!["[launch] the launch code from a link has expired; ignoring it".to_string()]);
        assert!(notes.iter().all(|n| !n.contains(&old)));
    }

    #[test]
    fn nothing_handed_gives_nothing() {
        let mut notes = Vec::new();
        assert_eq!(first_good(&[], 0, &mut notes), None);
        assert!(notes.is_empty());
    }

    #[test]
    fn a_valid_saved_code_is_loaded_until_it_expires() {
        let dir = temp_dir("valid");
        let t = token(1_800_000_000);
        std::fs::write(code_file(&dir), format!("{t}\n")).unwrap();
        assert_eq!(load_saved(&dir, 1_799_999_999).as_deref(), Some(t.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_expired_saved_code_is_not_loaded() {
        let dir = temp_dir("expired");
        std::fs::write(code_file(&dir), token(1_800_000_000)).unwrap();
        assert_eq!(load_saved(&dir, 1_800_000_000), None);
        assert_eq!(load_saved(&dir, 1_900_000_000), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn garbage_is_not_loaded() {
        let dir = temp_dir("garbage");
        for junk in ["", "hello", "v1.a.b", "v1.!!.??", "v1.a.b c", "\u{0}v1.a.b", "v1.%41.b"] {
            std::fs::write(code_file(&dir), junk).unwrap();
            assert_eq!(load_saved(&dir, 0), None, "{junk:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_oversized_file_is_not_loaded() {
        let dir = temp_dir("oversize");
        std::fs::write(code_file(&dir), vec![b'a'; MAX_LEN * 4]).unwrap();
        assert_eq!(load_saved(&dir, 0), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_file_gives_none() {
        let dir = temp_dir("missing");
        assert_eq!(load_saved(&dir, 0), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_then_load_round_trips_and_leaves_no_temporary_file() {
        let dir = temp_dir("round");
        let t = token(1_800_000_000);
        save(&dir, &format!("  {t}\n")).unwrap();
        assert_eq!(std::fs::read_to_string(code_file(&dir)).unwrap(), t);
        assert_eq!(load_saved(&dir, 1_700_000_000).as_deref(), Some(t.as_str()));
        let leftovers: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from(FILE)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_refuses_what_the_client_would_not_take() {
        let dir = temp_dir("refuse");
        assert!(save(&dir, "v1.a b").is_err());
        assert!(save(&dir, "").is_err());
        assert!(!code_file(&dir).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn the_saved_file_is_private_to_the_player() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("mode");
        save(&dir, "v1.a.b").unwrap();
        let mode = std::fs::metadata(code_file(&dir)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // a file that was there with looser permissions is replaced by a private one
        std::fs::set_permissions(code_file(&dir), std::fs::Permissions::from_mode(0o644)).unwrap();
        save(&dir, "v1.c.d").unwrap();
        let mode = std::fs::metadata(code_file(&dir)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(std::fs::read_to_string(code_file(&dir)).unwrap(), "v1.c.d");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_at_the_saved_path_is_replaced_not_followed() {
        let dir = temp_dir("symlink");
        let elsewhere = dir.join("elsewhere.txt");
        std::fs::write(&elsewhere, "keep me").unwrap();
        std::os::unix::fs::symlink(&elsewhere, code_file(&dir)).unwrap();
        save(&dir, "v1.a.b").unwrap();
        // the file the link pointed at is untouched
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "keep me");
        // the saved path is now a plain file with the code
        assert!(!std::fs::symlink_metadata(code_file(&dir)).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(code_file(&dir)).unwrap(), "v1.a.b");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
