//! Locating the GitHub CLI. Shared by the opt-in features that ask GitHub something through `gh`.

use std::path::PathBuf;

/// The `gh` executable as an absolute path, or an error. The command runs inside the repository being inspected, so a relative PATH entry
/// (an empty one or `.`) must never resolve to a `gh` that the repository itself contains; and with nothing found, fail closed instead
/// of handing the bare name to the OS, which on Windows also searches the current folder.
pub(crate) fn find_gh() -> Result<PathBuf, String> {
    let name = if cfg!(windows) { "gh.exe" } else { "gh" };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&path).filter(|d| d.is_absolute()).collect();
    // a desktop app started from the Dock or Start menu may not have the shell's PATH
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].iter().map(PathBuf::from));
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file()).ok_or_else(|| "could not find the GitHub CLI (gh) in an absolute PATH folder; install it and sign in".to_string())
}
