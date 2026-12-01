//! Build script: generates Tauri's context and the permission files for the launcher's own
//! commands, so each command needs an `allow-*` entry in a capability to be callable.

fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "launcher_info",
            "check_update",
            "install_update",
            "versions_state",
            "install_channel",
            "start_game",
            "game_log_tail",
        ]),
    ))
    .expect("tauri build script failed");
}
