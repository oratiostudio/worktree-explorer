//! Tauri's `externalBin` needs `binaries/worktree-explorer-cli-<target>` to exist when the app is compiled, even for `cargo check`,
//! Clippy and the tests. `scripts/prepare-sidecar.mjs` builds the real one. So that those builds need no extra step, a debug build
//! stages a small stand-in when the file is missing (the app's Settings then reports that the bundled tool did not run). A release
//! build never does: it stops with a message, so an installer cannot ship a stand-in.

use std::path::Path;

/// First bytes of the stand-in file; `scripts/prepare-sidecar.mjs` recognises it.
const MARKER: &str = "worktree-explorer sidecar placeholder";

fn main() {
    println!("cargo:rerun-if-changed=binaries");
    stage_sidecar();
    tauri_build::build()
}

fn stage_sidecar() {
    let target = std::env::var("TARGET").expect("cargo sets TARGET");
    let ext = if target.contains("windows") { ".exe" } else { "" };
    let dir = Path::new("binaries");
    let file = dir.join(format!("worktree-explorer-cli-{target}{ext}"));
    let release = std::env::var("PROFILE").is_ok_and(|p| p == "release");
    let is_standin = |p: &Path| std::fs::read(p).map(|b| b.starts_with(MARKER.as_bytes())).unwrap_or(false);

    if release {
        if !file.is_file() || is_standin(&file) {
            panic!(
                "the command-line tool for {target} is not built: run `node scripts/prepare-sidecar.mjs --release --target {target}` first (`npm run tauri build` does this)"
            );
        }
    } else if !file.exists() {
        std::fs::create_dir_all(dir).expect("create src-tauri/binaries");
        std::fs::write(&file, format!("{MARKER}: run `npm run sidecar` to build the real one\n")).expect("write the stand-in");
    }
}
