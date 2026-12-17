//! Locating and starting the GitHub CLI. Shared by the opt-in features that ask GitHub something through `gh`, so both follow one rule:
//!
//! - `gh` is resolved to an absolute path from absolute PATH folders only (never an empty or `.` entry, never the current folder), and
//!   the OS is handed that absolute path, so Windows' "current folder first" search cannot pick another `gh.exe`;
//! - a `gh` that lives inside the repository being inspected or any of its worktrees (after resolving links) is refused, not skipped;
//! - it runs in its own install folder, never inside the repository, and is told which repository to ask about explicitly
//!   (`HOST/OWNER/NAME` from the `origin` remote), so nothing it starts is looked up in, or configured by, the repository's folder.

use crate::git;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Folders a desktop app started from the Dock or Start menu may need, because it may not have the shell's PATH.
const EXTRA_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"];

/// The first `gh` in the absolute folders of `path_var` (then `EXTRA_DIRS`), canonicalised. An error when there is none, or when the one
/// found lives inside any of `roots`.
fn find_gh_in(path_var: &OsStr, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let name = if cfg!(windows) { "gh.exe" } else { "gh" };
    let dirs = std::env::split_paths(path_var).chain(EXTRA_DIRS.iter().map(PathBuf::from));
    // on Windows `/usr/bin` has no drive, so it is not absolute either and is skipped
    let found = dirs
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .ok_or_else(|| "could not find the GitHub CLI (gh) in an absolute PATH folder; install it and sign in".to_string())?;
    let real = std::fs::canonicalize(&found).map_err(|e| format!("cannot resolve the GitHub CLI at {}: {e}", found.display()))?;
    if let Some(root) = roots.iter().find(|r| git::is_inside(&real, r) || git::is_inside(&found, r)) {
        return Err(format!(
            "refusing the GitHub CLI at {}: it is inside the repository being inspected ({}), which could have planted it",
            found.display(),
            root.display()
        ));
    }
    Ok(real)
}

/// `HOST/OWNER/NAME` from a GitHub remote URL (`https://host/owner/name(.git)`, `ssh://[user@]host[:port]/owner/name(.git)` or
/// `[user@]host:owner/name(.git)`), or None for anything else. Every part is checked to be plain, so it can never read as an option.
fn parse_remote(url: &str) -> Option<String> {
    let url = url.trim();
    let (host, path) = if let Some((scheme, rest)) = url.split_once("://") {
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = match scheme.to_ascii_lowercase().as_str() {
            "https" | "http" => host,
            // an ssh port says nothing about the web host gh talks to
            "ssh" | "git+ssh" => host.split_once(':').map_or(host, |(h, _)| h),
            _ => return None,
        };
        (host, path)
    } else {
        let (authority, path) = url.split_once(':')?;
        if authority.contains('/') || authority.contains('\\') {
            return None;
        }
        (authority.rsplit_once('@').map_or(authority, |(_, h)| h), path)
    };
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = path.split_once('/')?;
    let plain = |s: &str, extra: &[char]| {
        !s.is_empty() && !s.starts_with('-') && s != "." && s != ".." && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || extra.contains(&c))
    };
    if !plain(host, &['.']) || !plain(owner, &['_', '.']) || !plain(name, &['_', '.']) {
        return None;
    }
    Some(format!("{}/{owner}/{name}", host.to_ascii_lowercase()))
}

/// Which remote names the repository on GitHub, chosen as gh itself chooses when run in the folder: the remote marked by
/// `gh repo set-default` (`remote.<name>.gh-resolved`), else `upstream`, `github`, `origin` in that order, else the only remote.
/// Returns the remote's name, its URL and the gh-resolved OWNER/NAME when one other than "base" is set. `remote_v` is `git remote -v`
/// output, `resolved` is `git config --get-regexp` output.
fn pick_remote(remote_v: &str, resolved: &str) -> Option<(String, String, Option<String>)> {
    let mut remotes: Vec<(String, String)> = Vec::new();
    for l in remote_v.lines() {
        let Some(rest) = l.strip_suffix(" (fetch)") else { continue };
        if let Some((name, url)) = rest.split_once('\t') {
            remotes.push((name.to_string(), url.to_string()));
        }
    }
    let url_of = |n: &str| remotes.iter().find(|(r, _)| r == n).map(|(_, u)| u.clone());
    for l in resolved.lines() {
        let Some((key, value)) = l.split_once(' ') else { continue };
        let Some(name) = key.strip_prefix("remote.").and_then(|k| k.strip_suffix(".gh-resolved")) else { continue };
        if let Some(url) = url_of(name) {
            return Some((name.to_string(), url, Some(value.trim().to_string()).filter(|v| v != "base")));
        }
    }
    for name in ["upstream", "github", "origin"] {
        if let Some(url) = url_of(name) {
            return Some((name.to_string(), url, None));
        }
    }
    match &remotes[..] {
        [(name, url)] => Some((name.clone(), url.clone(), None)),
        _ => None,
    }
}

/// The repository `gh` is asked about, as `HOST/OWNER/NAME`, from the repository's remotes (see `pick_remote`).
fn repo_slug(repo: &str) -> Result<String, String> {
    let remote_v = git::run(repo, &["remote", "-v"]).map_err(|e| format!("could not list the remotes ({e})"))?;
    // exits 1 when nothing is set, which is not an error here
    let resolved = git::run(repo, &["config", "--get-regexp", r"^remote\..*\.gh-resolved$"]).unwrap_or_default();
    let (name, url, chosen) = pick_remote(&remote_v, &resolved).ok_or("no remote names the GitHub repository (several remotes and none is upstream, github or origin; run `gh repo set-default`)")?;
    let slug = parse_remote(&url).ok_or_else(|| format!("the `{name}` remote is not a GitHub repository URL that gh can be pointed at"))?;
    match chosen {
        // `gh repo set-default OWNER/NAME` on that remote's host
        Some(v) => {
            let host = slug.split('/').next().unwrap_or_default();
            parse_remote(&format!("https://{host}/{v}")).ok_or_else(|| format!("the `gh repo set-default` choice {v:?} is not OWNER/NAME"))
        }
        None => Ok(slug),
    }
}

fn command_in(repo: &str, path_var: &OsStr) -> Result<(Command, String), String> {
    let slug = repo_slug(repo)?;
    let gh = find_gh_in(path_var, &git::repo_roots(repo)?)?;
    // its own install folder: known to exist, absolute and outside the repository (checked above)
    let cwd = gh.parent().map(Path::to_path_buf).ok_or("the GitHub CLI has no parent folder")?;
    let mut c = Command::new(&gh);
    // GH_REPO and GH_HOST could point gh at another repository than the one named on the command line
    c.current_dir(cwd).env_remove("GH_REPO").env_remove("GH_HOST");
    Ok((c, slug))
}

/// A `gh` command for asking about `repo`, and the `HOST/OWNER/NAME` to pass it (`--repo`, or the repository argument). The program is
/// an absolute path outside the repository and the working folder is not inside it. Read-only use only.
pub(crate) fn command(repo: &str) -> Result<(Command, String), String> {
    command_in(repo, &std::env::var_os("PATH").unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn remote_urls_become_host_owner_name_and_anything_else_is_refused() {
        let p = |u: &str| parse_remote(u);
        assert_eq!(p("https://github.com/o/n.git").as_deref(), Some("github.com/o/n"));
        assert_eq!(p("https://user:tok@GitHub.com/o/n/").as_deref(), Some("github.com/o/n"));
        assert_eq!(p("git@github.com:o/n.git").as_deref(), Some("github.com/o/n"));
        assert_eq!(p("ssh://git@ghe.example.com:2222/my-org/my.repo").as_deref(), Some("ghe.example.com/my-org/my.repo"));
        assert_eq!(p("C:/repos/origin.git"), None, "a local path is not a GitHub repository");
        assert_eq!(p("/srv/origin.git"), None);
        assert_eq!(p("file:///srv/o/n.git"), None);
        assert_eq!(p("https://github.com:8443/o/n"), None, "a web port gh cannot be told about");
        assert_eq!(p("https://github.com/o/n/extra"), None);
        assert_eq!(p("https://github.com/acme/.github.git").as_deref(), Some("github.com/acme/.github"), "a name may start with a dot");
        assert_eq!(p("https://github.com/o/.."), None);
        assert_eq!(p("https://github.com/-o/n"), None, "nothing that reads as an option");
        assert_eq!(p("https://github.com/o/--repo"), None);
        assert_eq!(p("git@github.com:o/n;rm"), None);
        assert_eq!(p(""), None);
    }

    #[test]
    fn the_remote_is_chosen_as_gh_chooses_it() {
        let v = "origin\thttps://github.com/me/fork.git (fetch)\norigin\thttps://github.com/me/fork.git (push)\nupstream\tgit@github.com:org/proj.git (fetch)\n";
        let pick = |v: &str, r: &str| pick_remote(v, r).map(|(n, _, c)| (n, c));
        assert_eq!(pick(v, ""), Some(("upstream".into(), None)), "upstream before origin, as gh does");
        assert_eq!(pick(v, "remote.origin.gh-resolved base\n"), Some(("origin".into(), None)), "`gh repo set-default` wins");
        assert_eq!(pick(v, "remote.upstream.gh-resolved org/other\n"), Some(("upstream".into(), Some("org/other".into()))));
        assert_eq!(pick("mine\thttps://github.com/o/n (fetch)\n", ""), Some(("mine".into(), None)), "the only remote");
        assert_eq!(pick("a\thttps://github.com/o/n (fetch)\nb\thttps://github.com/o/m (fetch)\n", ""), None, "several, none known: refuse");
        assert_eq!(pick("", ""), None);
    }

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn plant(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let f = dir.join(if cfg!(windows) { "gh.exe" } else { "gh" });
        std::fs::write(&f, b"").unwrap();
        f
    }

    #[test]
    fn a_gh_inside_the_repository_is_refused_and_relative_path_entries_are_never_used() {
        let t = Tmp(std::env::temp_dir().join(format!("wc-gh-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&t.0);
        let repo = t.0.join("repo");
        plant(&repo.join("tools"));
        let good = plant(&t.0.join("bin"));
        let roots = vec![repo.clone()];

        let path: OsString = std::env::join_paths([repo.join("tools"), t.0.join("bin")]).unwrap();
        let err = find_gh_in(&path, &roots).unwrap_err();
        assert!(err.contains("inside the repository"), "{err}");

        let path: OsString = std::env::join_paths([PathBuf::from("."), PathBuf::from("tools"), t.0.join("bin")]).unwrap();
        assert_eq!(find_gh_in(&path, &roots).unwrap(), std::fs::canonicalize(&good).unwrap());
        // a root given in another letter case or with a trailing separator is still the same folder on Windows and macOS
        if cfg!(any(windows, target_os = "macos")) {
            let path: OsString = std::env::join_paths([repo.join("tools")]).unwrap();
            let upper = vec![PathBuf::from(format!("{}/", repo.to_string_lossy().to_uppercase()))];
            assert!(find_gh_in(&path, &upper).is_err());
        }
    }

    #[test]
    fn the_command_is_absolute_runs_outside_the_repository_and_names_it() {
        let t = Tmp(std::env::temp_dir().join(format!("wc-ghcmd-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&t.0);
        let (repo, wt) = (t.0.join("repo"), t.0.join("wt"));
        std::fs::create_dir_all(&repo).unwrap();
        let g = |args: &[&str]| {
            let o = Command::new("git").arg("-C").arg(&repo).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        };
        g(&["init", "-q", "-b", "main"]);
        g(&["commit", "-q", "--allow-empty", "-m", "init"]);
        g(&["remote", "add", "origin", "https://github.com/example/project.git"]);
        g(&["worktree", "add", "-q", "-b", "side", wt.to_str().unwrap()]);
        let good = plant(&t.0.join("bin"));
        let r = repo.to_str().unwrap();

        let (c, slug) = command_in(r, &std::env::join_paths([t.0.join("bin")]).unwrap()).unwrap();
        assert_eq!(slug, "github.com/example/project");
        assert_eq!(Path::new(c.get_program()), std::fs::canonicalize(&good).unwrap());
        assert!(Path::new(c.get_program()).is_absolute());
        let cwd = c.get_current_dir().expect("a working folder is always set");
        assert!(!git::is_inside(cwd, &repo) && !git::is_inside(cwd, &wt));

        // a gh in a worktree, or in the git folder, is the repository's too
        plant(&wt.join("bin"));
        let err = command_in(r, &std::env::join_paths([wt.join("bin"), t.0.join("bin")]).unwrap()).unwrap_err();
        assert!(err.contains("inside the repository"), "{err}");
        plant(&repo.join(".git").join("bin"));
        assert!(command_in(r, &std::env::join_paths([repo.join(".git").join("bin")]).unwrap()).is_err());

        // a fork: the upstream repository is the one asked about, or the one `gh repo set-default` chose
        g(&["remote", "add", "upstream", "git@github.com:example/upstream-project.git"]);
        assert_eq!(repo_slug(r).unwrap(), "github.com/example/upstream-project");
        g(&["config", "remote.upstream.gh-resolved", "example/chosen"]);
        assert_eq!(repo_slug(r).unwrap(), "github.com/example/chosen");
        g(&["config", "remote.upstream.gh-resolved", "example/-x"]);
        assert!(repo_slug(r).is_err(), "a set-default choice that reads as an option is refused");
        g(&["remote", "remove", "upstream"]);

        // no GitHub remote: refused before gh is even looked for
        g(&["remote", "set-url", "origin", t.0.join("elsewhere.git").to_str().unwrap()]);
        assert!(command_in(r, &std::env::join_paths([t.0.join("bin")]).unwrap()).is_err());
    }
}
