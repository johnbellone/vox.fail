//! Build script: records the commit this crate was built from, for the servers' support bundles
//! (`server::COMMIT`). Reads `VOX_BUILD` or `GITHUB_SHA`, as the site's build and the client's
//! `build.rs` do, and says `unknown` when neither is set.

fn main() {
    println!("cargo:rerun-if-env-changed=VOX_BUILD");
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    let commit = std::env::var("VOX_BUILD")
        .ok()
        .or_else(|| std::env::var("GITHUB_SHA").ok())
        .map(|s| s.trim().to_string())
        // only what a commit id looks like goes into the binary and the bundle
        .filter(|s| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=VOX_COMMIT={commit}");
}
