//! The native side of the planet's determinism check (`tools/dev/wasm_golden.sh`). Prints the five
//! hashes of `vox_core::planet::golden(7, [64, 32])` as hex, one per line, in the order continent,
//! map, climate, column, sky. `planet_golden_wasm` returns the same five values from WebAssembly (the script prints them).
//!
//! Run it with `cargo run --release -p vox-core --example planet_golden_native`.

fn main() {
    for hash in vox_core::planet::golden(7, [64, 32]) {
        println!("{hash:016x}");
    }
}
