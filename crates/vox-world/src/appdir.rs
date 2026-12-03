//! The Vox folder: where the two desktop apps (the game, `vox-client`, and Vox Avatar) keep
//! their files, and the move of an older Block Avatar folder into it.
//!
//! One rule for both apps, so a player finds their files in one place:
//! - next to the program when that folder is writable and the install is not managed (a portable
//!   copy, or running from source);
//! - otherwise `%APPDATA%\Vox` on Windows, `~/Library/Application Support/Vox` on macOS, and
//!   `$XDG_DATA_HOME/vox` (or `~/.local/share/vox`) elsewhere.
//!
//! `VOX_HOME` overrides both. A managed install (a Steam depot, or a macOS app bundle) never uses
//! the program's folder, because Steam replaces the depot on an update and a bundle is signed.
//!
//! Vox Avatar keeps its files in an `Avatar` folder inside the Vox folder, so the game's
//! `vox.log` and settings never share a file with the avatar's. [`migrate`] moves the older Block
//! Avatar folder there, once.
//!
//! Only the choice of folder is pure ([`choose_dir`]); the rest reads the environment or the disk.

use std::{
    io,
    path::{Path, PathBuf},
};

/// The systems whose folder conventions [`choose_dir`] follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Windows,
    Mac,
    Other,
}

/// The system this build runs on.
pub fn current_os() -> Os {
    if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "macos") {
        Os::Mac
    } else {
        Os::Other
    }
}

/// Whether the program sits in a managed install: a macOS app bundle (`Something.app/Contents/`
/// in its path), or a Steam install (a `steamapps` folder in its path, or Steam's app id in the
/// environment: `SteamAppId` or `SteamGameId`, which Steam sets when it starts the game). Pure, so
/// each path form can be tested. Both separators count, so a Windows path is recognised on any
/// system.
pub fn is_managed_install(exe: &Path, steam_app_id_env: bool) -> bool {
    let text = exe.to_string_lossy();
    let parts: Vec<&str> = text.split(['/', '\\']).collect();
    let steamapps = parts.contains(&"steamapps");
    let bundle = parts.windows(2).any(|w| w[0].ends_with(".app") && w[1] == "Contents");
    steam_app_id_env || steamapps || bundle
}

/// Whether this process runs from a managed install. Without a known program path, only Steam's
/// environment variables can say so.
pub fn is_managed_here(exe: Option<&Path>) -> bool {
    let steam_env = ["SteamAppId", "SteamGameId"].iter().any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()));
    exe.map_or(steam_env, |e| is_managed_install(e, steam_env))
}

/// The Vox folder for the environment given. Pure, so each system's choice can be tested.
/// `env_home` (`VOX_HOME`) wins; then `base` (the program's folder) when it is writable and the
/// install is not `managed`; then the system's own folder for an app's data. With none of those,
/// `base`. Every input is a parameter so each case can be tested without the environment; a struct
/// would only rename them.
#[allow(clippy::too_many_arguments)]
pub fn choose_dir(
    env_home: Option<PathBuf>,
    base: &Path,
    base_writable: bool,
    managed: bool,
    appdata: Option<PathBuf>,
    xdg: Option<PathBuf>,
    home: Option<PathBuf>,
    os: Os,
) -> PathBuf {
    if let Some(p) = env_home {
        return p;
    }
    if base_writable && !managed {
        return base.to_path_buf();
    }
    let own = match os {
        Os::Windows => appdata.map(|a| a.join("Vox")),
        Os::Mac => home.map(|h| h.join("Library").join("Application Support").join("Vox")),
        Os::Other => xdg
            .map(|x| x.join("vox"))
            .or_else(|| home.map(|h| h.join(".local").join("share").join("vox"))),
    };
    own.unwrap_or_else(|| base.to_path_buf())
}

/// Whether a file can be written in `dir`. The probe file is removed again.
pub fn writable(dir: &Path) -> bool {
    let probe = dir.join(".vox-write-test");
    let ok = std::fs::write(&probe, b"ok").is_ok();
    let _ = std::fs::remove_file(probe);
    ok
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The Vox folder for this run, from the environment. `env_home` is `VOX_HOME` (or a `--data-dir`
/// the caller already read), which wins. `base` is the program's folder, used only when it is
/// writable and the install is not `managed`. Does not create the folder; the caller does, after
/// anything that must happen first (see [`migrate`]).
pub fn vox_dir_from_env(env_home: Option<PathBuf>, base: &Path, managed: bool) -> PathBuf {
    // only probe the program's folder when it could be chosen: a managed install's folder is
    // never written to, not even by the probe
    let base_writable = env_home.is_none() && !managed && writable(base);
    choose_dir(
        env_home,
        base,
        base_writable,
        managed,
        env_path("APPDATA"),
        env_path("XDG_DATA_HOME"),
        env_path("HOME"),
        current_os(),
    )
}

/// What [`migrate`] did, which tells the caller which folder to use.
#[derive(Debug, PartialEq, Eq)]
pub enum Migration {
    /// Nothing moved: the old folder is missing, or the new one already has files. Use the new
    /// folder; the old one is not touched.
    Unchanged,
    /// The old folder was renamed to the new path. Use the new folder.
    Moved,
    /// The files were copied, and the old folder then removed. Use the new folder.
    Copied,
    /// The files were copied, but the old folder could not be removed. It now holds a
    /// `MOVED-TO-VOX.txt` note saying where the files went. Use the new folder.
    CopiedOldKept,
    /// The files could not be copied. The old folder stays where it is, and the program reads it
    /// in place. The text says why.
    UseOld(String),
}

/// Moves the files of an older app folder (`old`) into `new`, once. Only when `old` exists and
/// `new` is missing or empty: a populated `new` is never written to, and `old` is left alone.
/// The move is a rename when the two are on one volume; otherwise the files are copied, and the
/// old folder removed after the copy is complete. If copying fails, the partial copy is taken
/// back and the old folder is used in place. Never overwrites a file in `new`. A `new` inside `old`
/// is refused (nothing moves), since a copy could not finish inside its own source.
pub fn migrate(old: &Path, new: &Path) -> Migration {
    migrate_with(old, new, rename_dir, copy_tree, remove_tree)
}

fn rename_dir(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)
}

fn remove_tree(dir: &Path) -> io::Result<()> {
    std::fs::remove_dir_all(dir)
}

/// [`migrate`] with the rename, the copy and the removal passed in, so a test can make each fail.
fn migrate_with(
    old: &Path,
    new: &Path,
    rename: fn(&Path, &Path) -> io::Result<()>,
    copy: fn(&Path, &Path, &mut Vec<PathBuf>) -> io::Result<()>,
    remove: fn(&Path) -> io::Result<()>,
) -> Migration {
    if !old.is_dir() || populated(new) || new.starts_with(old) {
        return Migration::Unchanged;
    }
    if let Some(parent) = new.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if rename(old, new).is_ok() {
        return Migration::Moved;
    }
    let mut made = Vec::new();
    match copy(old, new, &mut made) {
        Ok(()) => match remove(old) {
            Ok(()) => Migration::Copied,
            Err(_) => {
                let note = format!(
                    "The files in this folder were copied to {}. This copy is kept because the old folder could not be removed.\n",
                    new.display()
                );
                let _ = std::fs::write(old.join("MOVED-TO-VOX.txt"), note);
                Migration::CopiedOldKept
            }
        },
        Err(e) => {
            // two runs can start together: the other one may have moved the old folder while this
            // one copied it. Then its files are in `new`, so this run only takes back its own copies.
            let taken_back = take_back(&made);
            if !old.is_dir() {
                return Migration::Unchanged;
            }
            let mut why = e.to_string();
            // a partial copy left behind would be read as a finished one by the next run
            if let Err(t) = taken_back {
                why.push_str(&format!(
                    "; the partial copy in {} could not be taken back ({t}), so it is still there",
                    new.display()
                ));
            }
            Migration::UseOld(why)
        }
    }
}

/// Whether `dir` is a folder with something in it.
fn populated(dir: &Path) -> bool {
    std::fs::read_dir(dir).map(|mut d| d.next().is_some()).unwrap_or(false)
}

/// Takes back what a failed copy made, newest first. A folder is removed only when it is empty, so
/// nothing another run put in it is deleted.
fn take_back(made: &[PathBuf]) -> io::Result<()> {
    let mut first_err = None;
    for path in made.iter().rev() {
        let r = if path.is_dir() { std::fs::remove_dir(path) } else { std::fs::remove_file(path) };
        if let Err(e) = r {
            first_err.get_or_insert(e);
        }
    }
    first_err.map_or(Ok(()), Err)
}

/// Copies a folder tree, recording in `made` each file and folder it creates. A file already at the
/// target is an error, not an overwrite; a link or other entry is an error too, so that the old
/// folder is never removed with something not copied.
fn copy_tree(from: &Path, to: &Path, made: &mut Vec<PathBuf>) -> io::Result<()> {
    match std::fs::create_dir(to) {
        Ok(()) => made.push(to.to_path_buf()),
        // a folder that is already there (the caller's, empty) is not ours to take back
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && to.is_dir() => {}
        Err(e) => return Err(e),
    }
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &target, made)?;
        } else if kind.is_file() {
            if target.exists() {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} is already there", target.display())));
            }
            std::fs::copy(entry.path(), &target)?;
            made.push(target);
        } else {
            return Err(io::Error::other(format!("{} is not a file or a folder", entry.path().display())));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    const ALL: [Os; 3] = [Os::Windows, Os::Mac, Os::Other];

    #[test]
    fn appdir_vox_home_wins_on_every_system() {
        for os in ALL {
            let got = choose_dir(Some(p("/custom")), &p("/prog"), true, false, Some(p("/appdata")), Some(p("/xdg")), Some(p("/home/a")), os);
            assert_eq!(got, p("/custom"), "{os:?}");
        }
    }

    #[test]
    fn appdir_a_writable_program_folder_is_used_on_every_system() {
        for os in ALL {
            let got = choose_dir(None, &p("/prog"), true, false, Some(p("/appdata")), Some(p("/xdg")), Some(p("/home/a")), os);
            assert_eq!(got, p("/prog"), "{os:?}");
        }
    }

    #[test]
    fn appdir_windows_uses_appdata_when_the_program_folder_is_read_only() {
        let got = choose_dir(None, &p("/prog"), false, false, Some(p("/users/a/AppData")), Some(p("/xdg")), Some(p("/home/a")), Os::Windows);
        assert_eq!(got, p("/users/a/AppData").join("Vox"));
    }

    #[test]
    fn appdir_mac_uses_application_support_when_the_program_folder_is_read_only() {
        let got = choose_dir(None, &p("/prog"), false, false, Some(p("/appdata")), Some(p("/xdg")), Some(p("/users/a")), Os::Mac);
        assert_eq!(got, p("/users/a").join("Library").join("Application Support").join("Vox"));
    }

    #[test]
    fn appdir_other_systems_use_xdg_data_home_then_local_share() {
        let got = choose_dir(None, &p("/prog"), false, false, Some(p("/appdata")), Some(p("/xdg")), Some(p("/home/a")), Os::Other);
        assert_eq!(got, p("/xdg").join("vox"));
        let got = choose_dir(None, &p("/prog"), false, false, None, None, Some(p("/home/a")), Os::Other);
        assert_eq!(got, p("/home/a").join(".local").join("share").join("vox"));
    }

    #[test]
    fn appdir_a_read_only_program_folder_with_nowhere_else_falls_back_to_it() {
        for os in ALL {
            let got = choose_dir(None, &p("/prog"), false, false, None, None, None, os);
            assert_eq!(got, p("/prog"), "{os:?}");
        }
    }

    #[test]
    fn appdir_appdata_is_not_used_off_windows() {
        let got = choose_dir(None, &p("/prog"), false, false, Some(p("/appdata")), None, None, Os::Other);
        assert_eq!(got, p("/prog"));
    }

    #[test]
    fn appdir_a_managed_install_skips_a_writable_program_folder_for_the_player_folder() {
        let got = choose_dir(None, &p("/steam/common/Vox"), true, true, Some(p("/appdata")), None, None, Os::Windows);
        assert_eq!(got, p("/appdata").join("Vox"));
        let got = choose_dir(None, &p("/Vox.app/Contents/MacOS"), true, true, None, None, Some(p("/users/a")), Os::Mac);
        assert_eq!(got, p("/users/a").join("Library").join("Application Support").join("Vox"));
        let got = choose_dir(None, &p("/steam/common/Vox"), true, true, None, Some(p("/xdg")), None, Os::Other);
        assert_eq!(got, p("/xdg").join("vox"));
    }

    #[test]
    fn appdir_a_managed_install_with_no_player_folder_falls_back_to_the_program_folder() {
        for os in ALL {
            let got = choose_dir(None, &p("/steam/common/Vox"), true, true, None, None, None, os);
            assert_eq!(got, p("/steam/common/Vox"), "{os:?}");
        }
    }

    #[test]
    fn appdir_vox_home_still_wins_for_a_managed_install() {
        let got = choose_dir(Some(p("/custom")), &p("/steam/common/Vox"), true, true, Some(p("/appdata")), None, None, Os::Windows);
        assert_eq!(got, p("/custom"));
    }

    #[test]
    fn appdir_a_mac_app_bundle_is_a_managed_install() {
        assert!(is_managed_install(&p("/Applications/Vox.app/Contents/MacOS/vox-client"), false));
        assert!(is_managed_install(&p("/home/a/Apps/Vox.app/Contents/MacOS/vox-client"), false));
    }

    #[test]
    fn appdir_a_steamapps_folder_is_a_managed_install_with_either_separator() {
        assert!(is_managed_install(&p("/home/a/.steam/steam/steamapps/common/Vox/vox-client"), false));
        assert!(is_managed_install(&p(r"C:\Program Files (x86)\Steam\steamapps\common\Vox\vox-client.exe"), false));
        assert!(is_managed_install(&p("C:/Program Files (x86)/Steam/steamapps/common/Vox/vox-client.exe"), false));
    }

    #[test]
    fn appdir_a_plain_folder_is_not_a_managed_install() {
        assert!(!is_managed_install(&p("/home/a/vox/vox-client"), false));
        assert!(!is_managed_install(&p(r"D:\Games\Vox\vox-client.exe"), false));
        // a folder named like a bundle, but not one: the Contents must follow the .app
        assert!(!is_managed_install(&p("/home/a/Vox.app-notes/Contents/x"), false));
        assert!(!is_managed_install(&p("/home/a/Contents/Vox.app/x"), false));
    }

    #[test]
    fn appdir_steams_app_id_in_the_environment_makes_a_managed_install() {
        assert!(is_managed_install(&p("/home/a/vox/vox-client"), true));
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vox-appdir-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn failing_rename(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::other("rename refused"))
    }

    #[test]
    fn appdir_migrate_moves_a_fresh_old_folder() {
        let root = temp_dir("fresh");
        let old = root.join("block-avatar");
        let new = root.join("vox").join("Avatar");
        write(&old.join("settings.toml"), "a");
        write(&old.join("clips").join("c.wav"), "b");
        assert_eq!(migrate(&old, &new), Migration::Moved);
        assert_eq!(std::fs::read_to_string(new.join("settings.toml")).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(new.join("clips").join("c.wav")).unwrap(), "b");
        assert!(!old.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn appdir_migrate_leaves_a_populated_new_folder_and_the_old_one_alone() {
        let root = temp_dir("populated");
        let old = root.join("block-avatar");
        let new = root.join("vox").join("Avatar");
        write(&old.join("settings.toml"), "old");
        write(&new.join("settings.toml"), "new");
        assert_eq!(migrate(&old, &new), Migration::Unchanged);
        assert_eq!(std::fs::read_to_string(new.join("settings.toml")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(old.join("settings.toml")).unwrap(), "old");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn appdir_migrate_moves_into_an_empty_new_folder() {
        let root = temp_dir("empty");
        let old = root.join("block-avatar");
        let new = root.join("Avatar");
        write(&old.join("gags.txt"), "g");
        std::fs::create_dir_all(&new).unwrap();
        assert_eq!(migrate(&old, &new), Migration::Moved);
        assert_eq!(std::fs::read_to_string(new.join("gags.txt")).unwrap(), "g");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn appdir_migrate_copies_when_the_rename_fails_and_removes_the_old_folder() {
        let root = temp_dir("copy");
        let old = root.join("block-avatar");
        let new = root.join("vox").join("Avatar");
        write(&old.join("questions").join("q.txt"), "q");
        assert_eq!(migrate_with(&old, &new, failing_rename, copy_tree, remove_tree), Migration::Copied);
        assert_eq!(std::fs::read_to_string(new.join("questions").join("q.txt")).unwrap(), "q");
        assert!(!old.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    fn failing_remove(_: &Path) -> io::Result<()> {
        Err(io::Error::other("remove refused"))
    }

    #[test]
    fn appdir_migrate_keeps_the_old_folder_with_a_note_when_it_cannot_be_removed() {
        let root = temp_dir("kept");
        let old = root.join("block-avatar");
        let new = root.join("vox").join("Avatar");
        write(&old.join("hotkeys.txt"), "h");
        assert_eq!(migrate_with(&old, &new, failing_rename, copy_tree, failing_remove), Migration::CopiedOldKept);
        assert_eq!(std::fs::read_to_string(new.join("hotkeys.txt")).unwrap(), "h");
        assert_eq!(std::fs::read_to_string(old.join("hotkeys.txt")).unwrap(), "h");
        let note = std::fs::read_to_string(old.join("MOVED-TO-VOX.txt")).unwrap();
        assert!(note.contains(&new.display().to_string()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn appdir_migrate_uses_the_old_folder_when_a_file_is_in_the_way() {
        let root = temp_dir("way");
        let old = root.join("block-avatar");
        // a file where the new folder should be: the rename fails and so does the copy
        let new = root.join("vox").join("Avatar");
        write(&old.join("settings.toml"), "s");
        write(&new, "not a folder");
        match migrate(&old, &new) {
            Migration::UseOld(why) => assert!(!why.is_empty()),
            other => panic!("expected UseOld, got {other:?}"),
        }
        // the old folder is untouched, and the file in the way is still there
        assert_eq!(std::fs::read_to_string(old.join("settings.toml")).unwrap(), "s");
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "not a folder");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Copies everything, then fails, like a copy that runs out of room at the last step.
    fn copy_all_then_fail(from: &Path, to: &Path, made: &mut Vec<PathBuf>) -> io::Result<()> {
        copy_tree(from, to, made)?;
        Err(io::Error::other("disk full"))
    }

    #[test]
    fn appdir_migrate_takes_back_a_partial_copy_when_copying_fails() {
        let root = temp_dir("partial");
        let old = root.join("block-avatar");
        let new = root.join("vox").join("Avatar");
        write(&old.join("a.txt"), "a");
        write(&old.join("clips").join("c.wav"), "c");
        assert_eq!(
            migrate_with(&old, &new, failing_rename, copy_all_then_fail, remove_tree),
            Migration::UseOld("disk full".to_string())
        );
        assert!(!new.exists(), "the partial copy is taken back");
        assert_eq!(std::fs::read_to_string(old.join("a.txt")).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(old.join("clips").join("c.wav")).unwrap(), "c");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Moves the old folder away and then reports a failure, as a run does when another run
    /// started at the same moment has already moved it.
    fn moved_by_another_run(from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)?;
        Err(io::Error::other("rename refused"))
    }

    #[test]
    fn appdir_migrate_leaves_a_folder_another_run_moved_alone() {
        let root = temp_dir("race");
        let old = root.join("block-avatar");
        let new = root.join("vox").join("Avatar");
        write(&old.join("settings.toml"), "s");
        write(&old.join("clips").join("c.wav"), "c");
        assert_eq!(migrate_with(&old, &new, moved_by_another_run, copy_tree, remove_tree), Migration::Unchanged);
        // the other run's files are still there: nothing of theirs is removed
        assert_eq!(std::fs::read_to_string(new.join("settings.toml")).unwrap(), "s");
        assert_eq!(std::fs::read_to_string(new.join("clips").join("c.wav")).unwrap(), "c");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn appdir_migrate_leaves_the_old_folder_alone_when_the_new_one_is_inside_it() {
        let root = temp_dir("inside");
        let old = root.join("block-avatar");
        let new = old.join("x").join("Avatar");
        write(&old.join("settings.toml"), "s");
        assert_eq!(migrate(&old, &new), Migration::Unchanged);
        assert_eq!(std::fs::read_to_string(old.join("settings.toml")).unwrap(), "s");
        assert!(!new.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn appdir_migrate_does_nothing_when_there_is_no_old_folder() {
        let root = temp_dir("none");
        let new = root.join("vox").join("Avatar");
        assert_eq!(migrate(&root.join("block-avatar"), &new), Migration::Unchanged);
        assert!(!new.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn appdir_copy_tree_never_overwrites_a_file() {
        let root = temp_dir("nooverwrite");
        let old = root.join("old");
        let new = root.join("new");
        write(&old.join("a.txt"), "old");
        write(&new.join("a.txt"), "new");
        assert!(copy_tree(&old, &new, &mut Vec::new()).is_err());
        assert_eq!(std::fs::read_to_string(new.join("a.txt")).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn appdir_env_home_is_the_folder_whatever_the_rest() {
        assert_eq!(vox_dir_from_env(Some(p("/custom")), &p("/prog"), true), p("/custom"));
        assert_eq!(vox_dir_from_env(Some(p("/custom")), &p("/prog"), false), p("/custom"));
    }
}
