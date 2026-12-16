//! Locating the GitHub CLI. Shared by the opt-in features that ask GitHub something through `gh`.

use std::path::PathBuf;

pub(crate) fn find_gh() -> PathBuf {
    let name = if cfg!(windows) { "gh.exe" } else { "gh" };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    // a desktop app started from the Dock or Start menu may not have the shell's PATH
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].iter().map(PathBuf::from));
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file()).unwrap_or_else(|| PathBuf::from(name))
}
