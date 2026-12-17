//! Is the repository archived on GitHub? Only built with the `archive-cleanup` feature.
//!
//! An archived repository is read-only on GitHub: nothing more can be pushed, so a branch or worktree that exists only
//! on this machine can never be published. That makes a *backup* (see `actions::archived_backup_cleanup`) the right
//! safety net before cleanup instead of "push it first". The answer is looked up inside that action, never passed in by
//! a caller, so a caller cannot fake it. This is a network call (`gh repo view`) and only ever happens on request.

use crate::gh;
use crate::git;
use std::time::Duration;

/// What GitHub says about the repository.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoInfo {
    pub archived: bool,
    /// GitHub's default branch. The local `origin/HEAD` is only a hint that can be stale; this is the authority. None only for a repository
    /// with no commits, which GitHub reports as an explicit `null`.
    pub default_branch: Option<String>,
}

/// Parse `gh repo view --json isArchived,defaultBranchRef`. Anything but that exact shape is an error, so an unexpected or partial answer
/// never counts as "archived": `isArchived` must be a boolean and `defaultBranchRef` must be present, an object with a string `name` or an
/// explicit `null`.
pub fn parse(json: &str) -> Result<RepoInfo, String> {
    let bad = |what: &str| format!("unexpected output from gh: {what}");
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("unexpected output from gh: {e}"))?;
    let obj = v.as_object().ok_or_else(|| bad("not an object"))?;
    let archived = obj.get("isArchived").and_then(|a| a.as_bool()).ok_or_else(|| bad("isArchived is missing or not a boolean"))?;
    let default_branch = match obj.get("defaultBranchRef") {
        None => return Err(bad("defaultBranchRef is missing")),
        Some(serde_json::Value::Null) => None,
        Some(r) => {
            let name = r.get("name").and_then(|n| n.as_str()).ok_or_else(|| bad("defaultBranchRef has no name"))?;
            // an empty name would protect nothing: it matches no branch
            if name.trim().is_empty() {
                return Err(bad("defaultBranchRef has an empty name"));
            }
            Some(name.to_string())
        }
    };
    Ok(RepoInfo { archived, default_branch })
}

/// Ask GitHub, through `gh`, about the repository gh would pick from the remotes (see `gh::command_in`). Read-only. `gh` never runs inside the repository and must
/// not live in it (see `gh::command_in`).
pub fn lookup(repo: &str) -> Result<RepoInfo, String> {
    let c = command(repo, &gh::path_var(), None)?;
    let o = git::exec(c, Duration::from_secs(30)).map_err(|e| format!("could not ask GitHub (is gh installed and signed in?): {e}"))?;
    if !o.ok {
        return Err(format!("gh could not look up the repository: {}", o.stderr.trim()));
    }
    parse(&o.stdout)
}

/// The `gh repo view` command `lookup` runs (arguments as for `gh::command_in`).
fn command(repo: &str, path_var: &std::ffi::OsStr, known: Option<&dyn Fn(&str) -> bool>) -> Result<std::process::Command, String> {
    let (mut c, slug) = gh::command_in(repo, path_var, known)?;
    c.args(["repo", "view", &slug, "--json", "isArchived,defaultBranchRef"]);
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lookup_refuses_a_gh_inside_the_repository_and_names_the_repository_explicitly() {
        let (_t, repo, good) = gh::test_support::repo_with_planted_gh("archive-gh");
        let r = repo.to_str().unwrap();
        let gh_com = |h: &str| h == "github.com";
        let hostile = std::env::join_paths([repo.join("tools"), good.parent().unwrap().to_path_buf()]).unwrap();
        let err = command(r, &hostile, Some(&gh_com)).unwrap_err();
        assert!(err.contains("inside the repository"), "{err}");
        let c = command(r, &std::env::join_paths([good.parent().unwrap()]).unwrap(), Some(&gh_com)).unwrap();
        assert_eq!(std::path::Path::new(c.get_program()), good);
        assert!(!git::is_inside(c.get_current_dir().unwrap(), &repo));
        let args: Vec<_> = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args, ["repo", "view", "github.com/example/project", "--json", "isArchived,defaultBranchRef"]);
    }

    #[test]
    fn parses_gh_output_and_rejects_anything_else() {
        let ok = |archived, d: Option<&str>| Ok(RepoInfo { archived, default_branch: d.map(String::from) });
        assert_eq!(parse(r#"{"isArchived":true,"defaultBranchRef":{"name":"main"}}"#), ok(true, Some("main")));
        assert_eq!(parse(r#"{"isArchived":false,"defaultBranchRef":null}"#), ok(false, None));
        assert!(parse(r#"{"isArchived":true}"#).is_err(), "a missing defaultBranchRef is not the same as null");
        assert!(parse(r#"{"isArchived":true,"defaultBranchRef":{}}"#).is_err());
        assert!(parse(r#"{"isArchived":true,"defaultBranchRef":{"name":5}}"#).is_err());
        assert!(parse("[]").is_err());
        assert!(parse(r#"{"isArchived":true,"defaultBranchRef":{"name":""}}"#).is_err(), "an empty name protects no branch");
        assert!(parse(r#"{"isArchived":true,"defaultBranchRef":{"name":"  "}}"#).is_err());
        assert!(parse("").is_err());
        assert!(parse("{}").is_err());
        assert!(parse(r#"{"isArchived":"true","defaultBranchRef":null}"#).is_err());
        assert!(parse("gh: not logged in").is_err());
    }
}
