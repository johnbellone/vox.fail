//! Candidate 1, "Ink drop" (docs/design/studio-intro.md), the one the desktop game plays at its
//! start: the scene lives in the library (`vox_client::intro::ink_drop`) so the game and the lab
//! play the same thing; this example plays it alone.
//!
//! `cargo run --release -p vox-client --example intro_ink_drop`

fn main() {
    vox_client::intro::run(vox_client::intro::ink_drop::INTRO);
}
