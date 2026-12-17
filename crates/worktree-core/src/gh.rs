//! Locating and starting the GitHub CLI. Shared by the opt-in features that ask GitHub something through `gh`, so both follow one rule:
//!
//! - `gh` is resolved to an absolute path from absolute PATH folders only (never an empty or `.` entry, never the current folder), and
//!   the OS is handed that absolute path, so Windows' "current folder first" search cannot pick another `gh.exe`;
//! - a `gh` that lives inside the repository being inspected or any of its worktrees, by its own path or by where a link leads, is
//!   refused rather than skipped, because the repository could have planted it;
//! - it still runs in the repository, so `gh` itself picks the repository to ask about from the remotes, as it always has.

use crate::git;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::Command;

/// Folders a desktop app started from the Dock or Start menu may need, because it may not have the shell's PATH.
const EXTRA_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"];

/// The first `gh` in the absolute folders of `path_var` (then `EXTRA_DIRS`), as found (an absolute path; a link is kept, because launchers
/// such as Snap's pick the program by the name they are started as). An error when there is none, or when it, or what it resolves to,
/// lives inside any of `roots`.
fn find_gh_in(path_var: &OsStr, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let name = if cfg!(windows) { "gh.exe" } else { "gh" };
    let dirs = std::env::split_paths(path_var).chain(EXTRA_DIRS.iter().map(PathBuf::from));
    // on Windows `/usr/bin` has no drive, so it is not absolute either and is skipped
    let found = dirs.filter(|d| d.is_absolute()).map(|d| d.join(name)).find(|p| p.is_file()).ok_or_else(|| {
        if cfg!(windows) {
            "could not find the GitHub CLI (gh.exe) in an absolute PATH folder (a gh.cmd or gh.bat wrapper is not used); install it and sign in".to_string()
        } else {
            "could not find the GitHub CLI (gh) in an absolute PATH folder; install it and sign in".to_string()
        }
    })?;
    // `is_inside` looks at the path as given and at where its links lead, so a link in the repository that points out of it is refused too
    if let Some(root) = roots.iter().find(|r| git::is_inside(&found, r)) {
        return Err(format!(
            "refusing the GitHub CLI at {}: it is inside the repository being inspected ({}), which could have planted it",
            found.display(),
            root.display()
        ));
    }
    Ok(found)
}

/// The PATH `gh` is looked for in.
pub(crate) fn path_var() -> std::ffi::OsString {
    std::env::var_os("PATH").unwrap_or_default()
}

/// A `gh` command that runs in `repo`, for asking GitHub about it. The program is an absolute path that is not inside the repository.
/// Read-only use only. `path_var` is the PATH gh is looked for in (`path_var()` outside tests).
pub(crate) fn command_in(repo: &str, path_var: &OsStr) -> Result<Command, String> {
    let gh = find_gh_in(path_var, &git::repo_roots(repo)?)?;
    let mut c = Command::new(gh);
    // GH_REPO would override the repository gh finds from the folder, so a stray variable could make an unrelated repository answer
    c.current_dir(repo).env_remove("GH_REPO");
    Ok(c)
}

/// A git repository with a `gh` planted inside it (`tools/`) and one outside it, for the callers' tests.
#[cfg(test)]
pub(crate) mod test_support {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// Removes its folder when dropped.
    pub(crate) struct Tmp(pub(crate) PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// An empty file named like gh in `dir`.
    pub(crate) fn plant(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let f = dir.join(if cfg!(windows) { "gh.exe" } else { "gh" });
        std::fs::write(&f, b"").unwrap();
        f
    }

    /// (folder, repository, gh outside the repository); the repository has a gh in `tools/`.
    pub(crate) fn repo_with_planted_gh(tag: &str) -> (Tmp, PathBuf, PathBuf) {
        let t = Tmp(std::env::temp_dir().join(format!("wc-{tag}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&t.0);
        let repo = t.0.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["commit", "-q", "--allow-empty", "-m", "init"]] {
            let o = Command::new("git").arg("-C").arg(&repo).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        }
        plant(&repo.join("tools"));
        let good = plant(&t.0.join("bin"));
        (t, repo, good)
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{plant, repo_with_planted_gh};
    use super::*;
    use crate::gh::test_support::Tmp;

    #[test]
    fn a_gh_inside_the_repository_is_refused_and_relative_path_entries_are_never_used() {
        let t = Tmp(std::env::temp_dir().join(format!("wc-gh-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&t.0);
        let repo = t.0.join("repo");
        plant(&repo.join("tools"));
        let good = plant(&t.0.join("bin"));
        let roots = vec![repo.clone()];

        let path = std::env::join_paths([repo.join("tools"), t.0.join("bin")]).unwrap();
        let err = find_gh_in(&path, &roots).unwrap_err();
        assert!(err.contains("inside the repository"), "{err}");

        let path = std::env::join_paths([PathBuf::from("."), PathBuf::from("tools"), t.0.join("bin")]).unwrap();
        assert_eq!(find_gh_in(&path, &roots).unwrap(), good);
        // a root given in another letter case or with a trailing separator is still the same folder on Windows and macOS
        if cfg!(any(windows, target_os = "macos")) {
            let path = std::env::join_paths([repo.join("tools")]).unwrap();
            let upper = vec![PathBuf::from(format!("{}/", repo.to_string_lossy().to_uppercase()))];
            assert!(find_gh_in(&path, &upper).is_err());
        }
    }

    /// A link inside the repository that leads to a gh outside it is still a program the repository chose to put on PATH.
    #[cfg(unix)]
    #[test]
    fn a_link_in_the_repository_to_a_gh_outside_it_is_refused() {
        let (t, repo, good) = repo_with_planted_gh("gh-link");
        let tools = repo.join("linked");
        std::fs::create_dir_all(&tools).unwrap();
        std::os::unix::fs::symlink(&good, tools.join("gh")).unwrap();
        let path = std::env::join_paths([tools]).unwrap();
        let err = find_gh_in(&path, std::slice::from_ref(&repo)).unwrap_err();
        assert!(err.contains("inside the repository"), "{err}");
        // and a folder that is itself a link into the repository
        let dir = t.0.join("alias-bin");
        std::os::unix::fs::symlink(repo.join("tools"), &dir).unwrap();
        let path = std::env::join_paths([dir]).unwrap();
        assert!(find_gh_in(&path, std::slice::from_ref(&repo)).is_err());
    }

    #[test]
    fn the_command_runs_the_resolved_gh_in_the_repository() {
        let (_t, repo, good) = repo_with_planted_gh("gh-cmd");
        let r = repo.to_str().unwrap();
        let hostile = std::env::join_paths([repo.join("tools"), good.parent().unwrap().to_path_buf()]).unwrap();
        let err = command_in(r, &hostile).unwrap_err();
        assert!(err.contains("inside the repository"), "{err}");
        let c = command_in(r, &std::env::join_paths([good.parent().unwrap()]).unwrap()).unwrap();
        assert_eq!(std::path::Path::new(c.get_program()), good);
        assert_eq!(c.get_current_dir(), Some(repo.as_path()));
    }
}
