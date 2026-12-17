//! Locating and starting the GitHub CLI. Shared by the opt-in features that ask GitHub something through `gh`, so both follow one rule:
//!
//! - `gh` is resolved to an absolute path from absolute PATH folders only (never an empty or `.` entry, never the current folder), and
//!   the OS is handed that absolute path, so Windows' "current folder first" search cannot pick another `gh.exe`;
//! - a `gh` that lives inside the repository being inspected or any of its worktrees (after resolving links) is refused, not skipped;
//! - it runs in its own install folder, never inside the repository, and is told which repository to ask about explicitly
//!   (`HOST/OWNER/NAME` of the remote gh itself would pick, see `pick_remote`), so nothing it starts is looked up in, or configured by, the repository's folder.

use crate::git;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Folders a desktop app started from the Dock or Start menu may need, because it may not have the shell's PATH.
const EXTRA_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"];

/// The first `gh` in the absolute folders of `path_var` (then `EXTRA_DIRS`), as found (an absolute path; a link is kept, because launchers
/// such as Snap's pick the program by the name they are started as). An error when there is none, or when it, or what it resolves to,
/// lives inside any of `roots`.
fn find_gh_in(path_var: &OsStr, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let name = if cfg!(windows) { "gh.exe" } else { "gh" };
    let dirs = std::env::split_paths(path_var).chain(EXTRA_DIRS.iter().map(PathBuf::from));
    // on Windows `/usr/bin` has no drive, so it is not absolute either and is skipped
    let found = dirs
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .ok_or_else(|| {
            if cfg!(windows) {
                "could not find the GitHub CLI (gh.exe) in an absolute PATH folder (a gh.cmd or gh.bat wrapper is not used); install it and sign in".to_string()
            } else {
                "could not find the GitHub CLI (gh) in an absolute PATH folder; install it and sign in".to_string()
            }
        })?;
    let real = std::fs::canonicalize(&found).map_err(|e| format!("cannot resolve the GitHub CLI at {}: {e}", found.display()))?;
    if let Some(root) = roots.iter().find(|r| git::is_inside(&real, r) || git::is_inside(&found, r)) {
        return Err(format!(
            "refusing the GitHub CLI at {}: it is inside the repository being inspected ({}), which could have planted it",
            found.display(),
            root.display()
        ));
    }
    Ok(found)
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

/// An SSH remote (`ssh://`, `git+ssh://` or the `[user@]host:path` form), whose host may be an alias from the SSH config.
fn is_ssh_url(url: &str) -> bool {
    match url.trim().split_once("://") {
        Some((scheme, _)) => matches!(scheme.to_ascii_lowercase().as_str(), "ssh" | "git+ssh"),
        None => true,
    }
}

/// The `HostName` the SSH config text `config` gives the alias `host`, or None. Read, never run (no `ssh -G`): only plain `Host` blocks
/// that name the alias exactly count; patterns, `Match` blocks, `Include` and `%` tokens are not followed, so an alias they define is
/// simply not resolved and the remote does not count (fail closed). The first value found wins, as in ssh.
fn ssh_alias_host(config: &str, host: &str) -> Option<String> {
    let mut active = false;
    for l in config.lines() {
        let l = l.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let (key, value) = match l.split_once(|c: char| c.is_whitespace() || c == '=') {
            Some((k, v)) => (k, v.trim_start_matches(|c: char| c.is_whitespace() || c == '=').trim()),
            None => (l, ""),
        };
        match key.to_ascii_lowercase().as_str() {
            "host" => active = value.split_whitespace().any(|p| !p.contains(['*', '?', '!']) && p.eq_ignore_ascii_case(host)),
            "match" => active = false,
            "hostname" if active => {
                let v = value.trim_matches('"');
                return (!v.is_empty() && !v.contains('%')).then(|| v.to_ascii_lowercase());
            }
            _ => {}
        }
    }
    None
}

/// The user's SSH config (`~/.ssh/config`), read for `ssh_alias_host`; empty when there is none.
fn user_ssh_config() -> String {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    home.filter(|h| h.is_absolute()).and_then(|h| std::fs::read_to_string(h.join(".ssh").join("config")).ok()).unwrap_or_default()
}

/// gh's own preference among remotes when run in a folder: `upstream`, then `github`, then `origin`, then any other.
fn rank(name: &str) -> u8 {
    match name {
        "upstream" => 3,
        "github" => 2,
        "origin" => 1,
        _ => 0,
    }
}

/// The repository gh would ask about if it ran in the folder, as `HOST/OWNER/NAME`. Like gh, only remotes on a host gh knows (`known`)
/// count, so a remote URL alone can never make an unknown server speak for GitHub; among them the one marked by `gh repo set-default`
/// (`remote.<name>.gh-resolved`: `base`, or the OWNER/NAME it chose on that host) wins, then `upstream`, `github`, `origin`, else the
/// only remote. `remote_v` is `git remote -v` output, `resolved` is `git config --get-regexp` output. An SSH remote whose host is
/// not known is first translated through `alias` (the `HostName` of an SSH config `Host` alias, such as `github-work`), as gh does.
fn pick_remote(remote_v: &str, resolved: &str, known: &dyn Fn(&str) -> bool, alias: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    let chosen = |name: &str| {
        resolved.lines().find_map(|l| {
            let (key, value) = l.split_once(' ')?;
            (key.strip_prefix("remote.")?.strip_suffix(".gh-resolved")? == name).then(|| value.trim().to_string())
        })
    };
    let mut remotes: Vec<(String, String)> = Vec::new();
    for l in remote_v.lines() {
        let Some(rest) = l.strip_suffix(" (fetch)") else { continue };
        let Some((name, url)) = rest.split_once('\t') else { continue };
        let Some(mut slug) = parse_remote(url) else { continue };
        let (host, owner_name) = slug.split_once('/').unwrap_or_default();
        if !known(host) && is_ssh_url(url) {
            if let Some(real) = alias(host).and_then(|h| parse_remote(&format!("https://{h}/{owner_name}"))) {
                if known(real.split('/').next().unwrap_or_default()) {
                    slug = real;
                }
            }
        }
        if known(slug.split('/').next().unwrap_or_default()) {
            remotes.push((name.to_string(), slug));
        } else if chosen(name).is_some() {
            // the user's `gh repo set-default` choice must never be replaced silently by another remote
            return Err(format!("the `{name}` remote chosen with `gh repo set-default` is on a host gh is not signed in to (or could not be asked)"));
        }
    }
    remotes.sort_by_key(|(n, _)| std::cmp::Reverse(rank(n)));
    for (name, slug) in &remotes {
        match chosen(name).as_deref() {
            None => {}
            Some("base") => return Ok(slug.clone()),
            Some(v) => {
                let host = slug.split('/').next().unwrap_or_default();
                return parse_remote(&format!("https://{host}/{v}")).ok_or_else(|| format!("the `gh repo set-default` choice {v:?} is not OWNER/NAME"));
            }
        }
    }
    match &remotes[..] {
        [(n, slug), ..] if rank(n) > 0 => Ok(slug.clone()),
        [(_, slug)] => Ok(slug.clone()),
        [] => Err("no remote points at a GitHub repository on a host gh is signed in to".into()),
        _ => Err("several GitHub remotes and none is upstream, github or origin; run `gh repo set-default`".into()),
    }
}

/// The remotes and the `gh repo set-default` marks of `repo`. A failure to read either is an error: a mark that could not be read must
/// not silently fall back to another remote.
fn read_remotes(repo: &str) -> Result<(String, String), String> {
    let remote_v = git::run(repo, &["remote", "-v"]).map_err(|e| format!("could not list the remotes ({e})"))?;
    let mut c = git::command(repo, true);
    c.args(["config", "--get-regexp", r"^remote\..*\.gh-resolved$"]);
    let o = git::exec_raw(c, Duration::from_secs(30)).map_err(|e| format!("could not read the gh-resolved settings ({e})"))?;
    let resolved = match o.code {
        Some(0) => String::from_utf8_lossy(&o.stdout).into_owned(),
        Some(1) if o.stdout.is_empty() => String::new(), // nothing set
        _ => return Err(format!("could not read the gh-resolved settings: {}", String::from_utf8_lossy(&o.stderr).trim())),
    };
    Ok((remote_v, resolved))
}

fn base_command(gh: &Path) -> Result<Command, String> {
    // its own install folder: known to exist, absolute and outside the repository (checked by the caller)
    let cwd = gh.parent().ok_or("the GitHub CLI has no parent folder")?;
    let mut c = Command::new(gh);
    // GH_REPO and GH_HOST could point gh at another repository than the one named on the command line
    c.current_dir(cwd).env_remove("GH_REPO").env_remove("GH_HOST");
    Ok(c)
}

/// Is gh signed in to `host`? github.com always counts, as for gh itself. Asked offline (`gh auth token`); the token is dropped unread.
fn gh_knows(gh: &Path, host: &str) -> bool {
    if host == "github.com" {
        return true;
    }
    let Ok(mut c) = base_command(gh) else { return false };
    c.args(["auth", "token", "--hostname", host]);
    git::exec_raw(c, Duration::from_secs(15)).map(|o| o.ok).unwrap_or(false)
}

/// A `gh` command for asking about `repo`, and the `HOST/OWNER/NAME` to pass it (`--repo`, or the repository argument). The program is
/// an absolute path outside the repository and the working folder is not inside it. Read-only use only. `path_var` is the PATH gh is
/// looked for in (`path_var()` outside tests); `known` replaces the "is gh signed in to this host" probe in tests (None: ask gh).
pub(crate) fn command_in(repo: &str, path_var: &OsStr, known: Option<&dyn Fn(&str) -> bool>) -> Result<(Command, String), String> {
    let (remote_v, resolved) = read_remotes(repo)?;
    let gh = find_gh_in(path_var, &git::repo_roots(repo)?)?;
    let slug = match known {
        // tests: the caller's hosts, and never the SSH config of whoever runs them
        Some(k) => pick_remote(&remote_v, &resolved, k, &|_| None)?,
        None => {
            let ssh_config = std::cell::OnceCell::new();
            let alias = |h: &str| ssh_alias_host(ssh_config.get_or_init(user_ssh_config), h);
            pick_remote(&remote_v, &resolved, &|h| gh_knows(&gh, h), &alias)?
        }
    };
    Ok((base_command(&gh)?, slug))
}

/// The PATH `gh` is looked for in.
pub(crate) fn path_var() -> std::ffi::OsString {
    std::env::var_os("PATH").unwrap_or_default()
}

/// A git repository with a GitHub `origin` and a `gh` planted inside it (`tools/`), for the callers' tests.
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
        for args in [&["init", "-q", "-b", "main"][..], &["commit", "-q", "--allow-empty", "-m", "init"], &["remote", "add", "origin", "https://github.com/example/project.git"]] {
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
    use super::test_support::{plant, Tmp};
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
        let gh_com = |h: &str| h == "github.com";
        let pick = |v: &str, r: &str| pick_remote(v, r, &gh_com, &|_| None);
        assert_eq!(pick(v, "").unwrap(), "github.com/org/proj", "upstream before origin, as gh does");
        assert_eq!(pick(v, "remote.origin.gh-resolved base\n").unwrap(), "github.com/me/fork", "`gh repo set-default` wins");
        assert_eq!(pick(v, "remote.upstream.gh-resolved org/other\n").unwrap(), "github.com/org/other");
        assert!(pick(v, "remote.upstream.gh-resolved -x/y\n").is_err(), "a choice that reads as an option is refused");
        assert_eq!(pick("mine\thttps://github.com/o/n (fetch)\n", "").unwrap(), "github.com/o/n", "the only remote");
        assert!(pick("a\thttps://github.com/o/n (fetch)\nb\thttps://github.com/o/m (fetch)\n", "").is_err(), "several, none known: refuse");
        assert!(pick("", "").is_err());
        // a host gh is not signed in to never counts: not as the answer, not as a reason to skip origin
        let hostile = "upstream\thttps://evil.example.com/o/n (fetch)\norigin\thttps://github.com/me/proj (fetch)\n";
        assert_eq!(pick(hostile, "").unwrap(), "github.com/me/proj");
        assert!(pick(hostile, "remote.upstream.gh-resolved base\n").is_err(), "a set-default on an unknown host refuses, it is never answered by it");
        assert!(pick("origin\thttps://evil.example.com/o/n (fetch)\n", "").is_err());
        // but a set-default choice on a host gh does not confirm is never swapped for another remote
        assert!(pick("upstream\tgit@ghe.example.com:org/proj (fetch)\norigin\thttps://github.com/me/proj (fetch)\n", "remote.upstream.gh-resolved base\n").is_err());
        let ghe = |h: &str| h == "github.com" || h == "ghe.example.com";
        assert_eq!(pick_remote("origin\tgit@ghe.example.com:o/n (fetch)\n", "", &ghe, &|_| None).unwrap(), "ghe.example.com/o/n");
    }

    #[test]
    fn an_ssh_host_alias_is_translated_as_gh_translates_it() {
        let cfg = "# work account\nHost github-work\n  HostName github.com\n  IdentityFile ~/.ssh/work\nHost evil-alias\n  HostName evil.example.com\n\
                   Host *.wild\n  HostName github.com\nHost pct\n  HostName %h.example.com\nMatch host matched\n  HostName github.com\n";
        assert_eq!(ssh_alias_host(cfg, "github-work").as_deref(), Some("github.com"));
        assert_eq!(ssh_alias_host("Host=a b\nHostName=GitHub.com\n", "b").as_deref(), Some("github.com"));
        assert_eq!(ssh_alias_host(cfg, "x.wild"), None, "patterns are not followed");
        assert_eq!(ssh_alias_host(cfg, "pct"), None, "tokens are not expanded");
        assert_eq!(ssh_alias_host(cfg, "matched"), None, "Match blocks are not evaluated");
        assert_eq!(ssh_alias_host(cfg, "unknown"), None);

        let gh_com = |h: &str| h == "github.com";
        let alias = |h: &str| ssh_alias_host(cfg, h);
        let pick = |v: &str| pick_remote(v, "", &gh_com, &alias);
        assert_eq!(pick("origin\tgit@github-work:o/n.git (fetch)\n").unwrap(), "github.com/o/n");
        assert_eq!(pick("origin\tssh://git@github-work/o/n (fetch)\n").unwrap(), "github.com/o/n");
        // only SSH remotes are translated, and the translated host must still be one gh knows
        assert!(pick("origin\thttps://github-work/o/n (fetch)\n").is_err());
        assert!(pick("origin\tgit@evil-alias:o/n (fetch)\n").is_err());
        // without the alias the remote does not count, as before
        assert!(pick_remote("origin\tgit@github-work:o/n (fetch)\n", "", &gh_com, &|_| None).is_err());
    }

    /// Not a real test: the stand-in `gh` of `a_planted_gh_never_runs_and_the_resolved_one_does`. That test copies this test binary as
    /// `gh` and starts it with `--ignored --exact` and this name; it then records which program ran, and where, in the marker file.
    #[test]
    #[ignore = "run only as the stand-in gh of another test"]
    fn stand_in_gh() {
        if let Some(m) = std::env::var_os("WC_STAND_IN_GH_MARKER") {
            let me = std::env::current_exe().unwrap();
            let cwd = std::env::current_dir().unwrap();
            std::fs::write(m, format!("{}\n{}", me.display(), cwd.display())).unwrap();
        }
    }

    #[test]
    fn a_planted_gh_never_runs_and_the_resolved_one_does() {
        let t = Tmp(std::env::temp_dir().join(format!("wc-ghrun-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&t.0);
        let repo = t.0.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let g = |args: &[&str]| {
            let o = Command::new("git").arg("-C").arg(&repo).args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        };
        g(&["init", "-q", "-b", "main"]);
        g(&["commit", "-q", "--allow-empty", "-m", "init"]);
        g(&["remote", "add", "origin", "https://github.com/example/project.git"]);
        // real programs that leave a marker when run: one planted in the repository (in a tool folder and at its top level), one outside
        let exe = std::env::current_exe().unwrap();
        let name = if cfg!(windows) { "gh.exe" } else { "gh" };
        let copy = |dir: &Path| {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::copy(&exe, dir.join(name)).unwrap();
        };
        copy(&repo.join("tools"));
        copy(&repo);
        copy(&t.0.join("bin"));
        let marker = t.0.join("ran.txt");
        let gh_com = |h: &str| h == "github.com";
        let r = repo.to_str().unwrap();
        let run = |path_var: &OsStr| -> Result<(), String> {
            let (mut c, _) = command_in(r, path_var, Some(&gh_com))?;
            let o = c.env("WC_STAND_IN_GH_MARKER", &marker).args(["--ignored", "--exact", "gh::tests::stand_in_gh", "--test-threads=1"]).output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            Ok(())
        };

        // the repository's gh first on PATH, and relative entries that would reach it: refused, and nothing ran
        let hostile = std::env::join_paths([repo.join("tools"), PathBuf::from("."), PathBuf::from(""), t.0.join("bin")]).unwrap();
        assert!(run(&hostile).unwrap_err().contains("inside the repository"));
        assert!(!marker.exists(), "a gh inside the repository was run");
        // only relative entries, which from the repository would reach its gh: never that one (a gh installed in a fixed system folder,
        // as on CI runners, may still be found, so it is not started here)
        match command_in(r, &std::env::join_paths([PathBuf::from("."), PathBuf::from("tools")]).unwrap(), Some(&gh_com)) {
            Ok((c, _)) => {
                let prog = Path::new(c.get_program());
                assert!(prog.is_absolute() && !git::is_inside(prog, &repo), "{prog:?}");
            }
            Err(e) => assert!(e.contains("could not find the GitHub CLI"), "refused for another reason: {e}"),
        }
        assert!(!marker.exists());

        // positive control: the stand-in outside the repository does run, as itself, outside the repository
        run(&std::env::join_paths([t.0.join("bin")]).unwrap()).unwrap();
        let ran = std::fs::read_to_string(&marker).expect("the resolved gh must actually run");
        let (prog, cwd) = ran.split_once('\n').unwrap();
        assert!(git::is_inside(Path::new(prog), &t.0.join("bin")), "{prog}");
        assert!(!git::is_inside(Path::new(cwd), &repo), "gh ran inside the repository: {cwd}");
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
        assert_eq!(find_gh_in(&path, &roots).unwrap(), good);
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
        let gh_com = |h: &str| h == "github.com";
        let slug_of = |r: &str| read_remotes(r).and_then(|(v, res)| pick_remote(&v, &res, &gh_com, &|_| None));

        let (c, slug) = command_in(r, &std::env::join_paths([t.0.join("bin")]).unwrap(), Some(&gh_com)).unwrap();
        assert_eq!(slug, "github.com/example/project");
        assert_eq!(Path::new(c.get_program()), good);
        assert!(Path::new(c.get_program()).is_absolute());
        let cwd = c.get_current_dir().expect("a working folder is always set");
        assert!(!git::is_inside(cwd, &repo) && !git::is_inside(cwd, &wt));

        // a gh in a worktree, or in the git folder, is the repository's too
        plant(&wt.join("bin"));
        let err = command_in(r, &std::env::join_paths([wt.join("bin"), t.0.join("bin")]).unwrap(), Some(&gh_com)).unwrap_err();
        assert!(err.contains("inside the repository"), "{err}");
        plant(&repo.join(".git").join("bin"));
        assert!(command_in(r, &std::env::join_paths([repo.join(".git").join("bin")]).unwrap(), Some(&gh_com)).is_err());

        // a fork: the upstream repository is the one asked about, or the one `gh repo set-default` chose
        g(&["remote", "add", "upstream", "git@github.com:example/upstream-project.git"]);
        assert_eq!(slug_of(r).unwrap(), "github.com/example/upstream-project");
        g(&["config", "remote.upstream.gh-resolved", "example/chosen"]);
        assert_eq!(slug_of(r).unwrap(), "github.com/example/chosen");
        g(&["config", "remote.upstream.gh-resolved", "example/-x"]);
        assert!(slug_of(r).is_err(), "a set-default choice that reads as an option is refused");
        g(&["remote", "remove", "upstream"]);

        // no GitHub remote: refused before gh is even looked for
        g(&["remote", "set-url", "origin", t.0.join("elsewhere.git").to_str().unwrap()]);
        assert!(command_in(r, &std::env::join_paths([t.0.join("bin")]).unwrap(), Some(&gh_com)).is_err());
    }
}
