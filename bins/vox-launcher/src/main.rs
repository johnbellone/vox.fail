//! The launcher's program: starts the Tauri window. The commands and the window setup are in
//! `vox_launcher_lib`, so the tests and the mobile entry point can share them.

// No console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    vox_launcher_lib::run();
}
