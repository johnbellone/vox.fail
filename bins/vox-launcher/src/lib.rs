//! The launcher's Tauri shell: one window that shows the launcher's version and checks for
//! and installs the launcher's own updates. The page is apps/launcher. The page can call only
//! the three commands here (see capabilities/default.json); the updater plugin is called from
//! Rust only, so the page never reaches the network itself.

use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::UpdaterExt;

/// The configuration file, for the tests that check its shape. At run time the key comes from
/// the configuration the app was built with (`app.config()`), which a release build may have
/// had its real key merged into (`tauri build --config`).
#[cfg(test)]
const CONFIG: &str = include_str!("../tauri.conf.json");

/// What tauri.conf.json holds until a real updater key is put in. Updates stay off with it.
const PLACEHOLDER_PUBKEY: &str = "REPLACE_WITH_TAURI_UPDATER_PUBKEY";

const UPDATES_OFF: &str = "updates are not set up in this build";

#[derive(Serialize)]
pub struct LauncherInfo {
    pub version: String,
    pub platform: String,
    pub data_dir: String,
    pub updates: bool,
}

#[derive(Serialize)]
pub struct UpdateInfo {
    pub version: String,
    pub notes: Option<String>,
}

/// Whether a configured updater key can be used: present, not empty, not the placeholder.
fn pubkey_usable(key: Option<&str>) -> bool {
    matches!(key, Some(k) if !k.trim().is_empty() && k != PLACEHOLDER_PUBKEY)
}

fn configured_pubkey(app: &AppHandle) -> Option<String> {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|u| u.get("pubkey"))
        .and_then(|k| k.as_str())
        .map(str::to_string)
}

fn updates_enabled(app: &AppHandle) -> bool {
    pubkey_usable(configured_pubkey(app).as_deref())
}

/// Removes control characters, and anything after `?` or `#` in a URL, so a log line or an
/// error shown to the page never carries a query string (which may hold a token).
fn scrub(msg: &str) -> String {
    // control characters become spaces, so a new line still separates words
    let clean: String = msg.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    clean
        .split(' ')
        // a URL, or anything with a query (`/dl/x?token=...`), loses everything from `?` or `#`
        .map(|word| match word.find(['?', '#']) {
            Some(cut) if word.contains("://") || word[cut..].contains('=') => &word[..cut],
            _ => word,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Appends one line to <app data>/launcher.log. Logging must never fail the caller, so
/// errors here are dropped.
fn log_line(app: &AppHandle, msg: &str) {
    let Ok(dir) = app.path().app_data_dir() else {
        return;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("launcher.log"))
    else {
        return;
    };
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let _ = writeln!(file, "{secs} {}", scrub(msg));
}

/// Logs a failure and returns it for the page, without any query string.
fn fail(app: &AppHandle, what: &str, err: impl std::fmt::Display) -> String {
    let msg = scrub(&format!("{what} failed: {err}"));
    log_line(app, &msg);
    msg
}

#[tauri::command]
fn launcher_info(app: AppHandle) -> Result<LauncherInfo, String> {
    let data_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    Ok(LauncherInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        platform: vox_dist::Platform::current()
            .map_or("unknown", |p| p.as_str())
            .to_string(),
        data_dir: data_dir.to_string_lossy().into_owned(),
        updates: updates_enabled(&app),
    })
}

#[tauri::command]
async fn check_update(app: AppHandle) -> Result<Option<UpdateInfo>, String> {
    if !updates_enabled(&app) {
        log_line(&app, &format!("update check skipped: {UPDATES_OFF}"));
        return Ok(None);
    }
    let found = app
        .updater()
        .map_err(|e| fail(&app, "update check", e))?
        .check()
        .await
        .map_err(|e| fail(&app, "update check", e))?;
    match found {
        Some(update) => {
            log_line(&app, &format!("launcher update {} is available", update.version));
            Ok(Some(UpdateInfo {
                version: update.version,
                notes: update.body,
            }))
        }
        None => {
            log_line(&app, "no launcher update");
            Ok(None)
        }
    }
}

#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    if !updates_enabled(&app) {
        return Err(UPDATES_OFF.to_string());
    }
    // Check again here: the page may have been open for a while, and the install must use the
    // update the server offers now.
    let update = app
        .updater()
        .map_err(|e| fail(&app, "install", e))?
        .check()
        .await
        .map_err(|e| fail(&app, "install", e))?
        .ok_or_else(|| "no update is available".to_string())?;
    log_line(&app, &format!("installing launcher {}", update.version));
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|e| fail(&app, "install", e))?;
    log_line(&app, "launcher update installed; restarting");
    // Restart into the new build. This does not return.
    app.restart();
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            launcher_info,
            check_update,
            install_update
        ])
        .run(tauri::generate_context!())
        .expect("error while running the Vox launcher");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conf() -> serde_json::Value {
        serde_json::from_str(CONFIG).expect("tauri.conf.json parses")
    }

    #[test]
    fn csp_has_no_eval_and_only_the_ipc_origin() {
        let csp = conf()["app"]["security"]["csp"]
            .as_str()
            .expect("csp is a string")
            .to_string();
        assert!(!csp.contains("unsafe-eval"), "csp allows eval: {csp}");
        for token in csp.split_whitespace() {
            if token.contains("://") {
                let token = token.trim_end_matches(';');
                assert_eq!(token, "http://ipc.localhost", "remote source in csp: {csp}");
            }
        }
    }

    #[test]
    fn global_tauri_is_off_and_frontend_is_local() {
        let c = conf();
        assert_eq!(c["app"]["withGlobalTauri"].as_bool(), Some(false));
        let dist = c["build"]["frontendDist"].as_str().expect("frontendDist");
        assert!(!dist.contains("://"), "frontendDist is remote: {dist}");
        assert!(!dist.starts_with('/'), "frontendDist is absolute: {dist}");
        assert!(c["build"].get("devUrl").is_none(), "devUrl is set");
    }

    #[test]
    fn updater_endpoint_is_the_launcher_channel() {
        let c = conf();
        let endpoints: Vec<&str> = c["plugins"]["updater"]["endpoints"]
            .as_array()
            .expect("endpoints")
            .iter()
            .map(|v| v.as_str().expect("endpoint string"))
            .collect();
        assert_eq!(endpoints, vec!["https://vox.fail/dl/launcher/latest.json"]);
    }

    #[test]
    fn capabilities_allow_exactly_the_launcher_commands() {
        let cap: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/default.json"))
                .expect("capability parses");
        let mut got: Vec<&str> = cap["permissions"]
            .as_array()
            .expect("permissions")
            .iter()
            .map(|v| v.as_str().expect("permission string"))
            .collect();
        got.sort_unstable();
        let mut want = vec![
            "core:app:default",
            "core:event:default",
            "core:window:default",
            "allow-launcher-info",
            "allow-check-update",
            "allow-install-update",
        ];
        want.sort_unstable();
        assert_eq!(got, want);
    }

    #[test]
    fn placeholder_key_turns_updates_off() {
        assert!(!pubkey_usable(None));
        assert!(!pubkey_usable(Some("")));
        assert!(!pubkey_usable(Some("  ")));
        assert!(!pubkey_usable(Some(PLACEHOLDER_PUBKEY)));
        assert!(pubkey_usable(Some("dW50cnVzdGVkIGNvbW1lbnQ6")));
    }

    #[test]
    fn scrub_drops_query_and_fragment() {
        assert_eq!(
            scrub("failed https://vox.fail/dl/launcher/latest.json?token=abc#x now"),
            "failed https://vox.fail/dl/launcher/latest.json now"
        );
        assert_eq!(scrub("a\u{7}b"), "a b");
        assert_eq!(scrub("GET /dl/x?token=abc failed"), "GET /dl/x failed");
        assert_eq!(scrub("what? nothing"), "what? nothing");
    }
}
