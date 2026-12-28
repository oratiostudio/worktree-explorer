//! Proof that a squash-merged branch really was merged, from GitHub. Only built with the `pr-merge-check` feature.
//!
//! git cannot prove a squash merge: the default branch holds one new commit, not the branch's commits. GitHub can: a pull request
//! whose head branch is this branch, whose state is MERGED, whose base is the default branch, and whose `headRefOid` equals the
//! local branch tip. If the tip moved after the merge, the extra commits are not in the default branch and nothing is proved.
//!
//! The evidence is looked up *inside* the action that deletes (`actions::delete_branch_merged_by_pr`), never passed in by a caller,
//! so a caller cannot fake it. This is the only network call in the crate other than a fetch the caller asks for.

use crate::gh;
use crate::git;
use serde::Deserialize;
use std::time::Duration;

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MergedPr {
    pub number: u64,
    /// The pull request's head commit when it was merged.
    pub head_ref_oid: String,
    /// The branch it was merged into.
    pub base_ref_name: String,
}

/// Looks up the merged pull requests whose head branch is the second argument, in the repository at the first.
pub(crate) type Lookup<'a> = dyn Fn(&str, &str) -> Result<Vec<MergedPr>, String> + 'a;

/// Parse `gh pr list --json number,headRefOid,baseRefName`. Anything that is not a list of such objects is an error.
pub fn parse(json: &str) -> Result<Vec<MergedPr>, String> {
    serde_json::from_str(json).map_err(|e| format!("unexpected output from gh: {e}"))
}

/// The pull request that proves `full_tip` (the branch's full commit id) was merged into `default_branch`, if there is one.
pub fn proves<'a>(prs: &'a [MergedPr], full_tip: &str, default_branch: &str) -> Option<&'a MergedPr> {
    if full_tip.len() < 40 {
        return None;
    }
    prs.iter().find(|p| p.head_ref_oid.eq_ignore_ascii_case(full_tip) && p.base_ref_name == default_branch)
}

/// Ask GitHub, through `gh` run in the repository, for the merged pull requests whose head branch is `branch`. Read-only. The `gh` used is
/// never one that lives in the repository (see `gh::command_in`).
pub fn lookup_gh(repo: &str, branch: &str) -> Result<Vec<MergedPr>, String> {
    let c = command(repo, branch, &gh::path_var())?;
    let o = git::exec(c, Duration::from_secs(30)).map_err(|e| format!("could not ask GitHub (is gh installed and signed in?): {e}"))?;
    if !o.ok {
        return Err(format!("gh could not list pull requests: {}", o.stderr.trim()));
    }
    parse(&o.stdout)
}

/// Is there an open pull request from `branch`? Read-only, through the same guarded `gh` as `lookup_gh`.
#[cfg(feature = "reset")]
pub(crate) fn has_open_pr(repo: &str, branch: &str) -> Result<bool, String> {
    if branch.starts_with('-') {
        return Err("refusing a branch name that looks like an option".into());
    }
    let mut c = gh::command_in(repo, &gh::path_var())?;
    c.args(["pr", "list", "--state", "open", "--limit", "1", "--json", "number", "--head", branch]);
    let o = git::exec(c, Duration::from_secs(30)).map_err(|e| format!("could not ask GitHub (is gh installed and signed in?): {e}"))?;
    if !o.ok {
        return Err(format!("gh could not list pull requests: {}", o.stderr.trim()));
    }
    let v: Vec<serde_json::Value> = serde_json::from_str(&o.stdout).map_err(|e| format!("unexpected output from gh: {e}"))?;
    Ok(!v.is_empty())
}

/// The `gh pr list` command `lookup_gh` runs.
fn command(repo: &str, branch: &str, path_var: &std::ffi::OsStr) -> Result<std::process::Command, String> {
    if branch.starts_with('-') {
        return Err("refusing a branch name that looks like an option".into());
    }
    let mut c = gh::command_in(repo, path_var)?;
    c.args(["pr", "list", "--state", "merged", "--limit", "30", "--json", "number,headRefOid,baseRefName", "--head", branch]);
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lookup_refuses_a_gh_inside_the_repository() {
        let (_t, repo, good) = gh::test_support::repo_with_planted_gh("prmerge-gh");
        let r = repo.to_str().unwrap();
        let hostile = std::env::join_paths([repo.join("tools"), good.parent().unwrap().to_path_buf()]).unwrap();
        assert!(command(r, "feature", &hostile).unwrap_err().contains("inside the repository"));
        let c = command(r, "feature", &std::env::join_paths([good.parent().unwrap()]).unwrap()).unwrap();
        assert_eq!(std::path::Path::new(c.get_program()), good);
        assert!(command(r, "--x", &hostile).is_err());
    }

    const TIP: &str = "0123456789abcdef0123456789abcdef01234567";

    fn pr(n: u64, oid: &str, base: &str) -> MergedPr {
        MergedPr { number: n, head_ref_oid: oid.into(), base_ref_name: base.into() }
    }

    #[test]
    fn parses_gh_output_and_rejects_anything_else() {
        let ok = parse(&format!(r#"[{{"number":7,"headRefOid":"{TIP}","baseRefName":"main"}}]"#)).unwrap();
        assert_eq!(ok, vec![pr(7, TIP, "main")]);
        assert_eq!(parse("[]").unwrap(), vec![]);
        assert!(parse("").is_err());
        assert!(parse("{}").is_err());
        assert!(parse(r#"[{"number":"7"}]"#).is_err());
        assert!(parse("gh: not logged in").is_err());
    }

    #[test]
    fn only_a_pr_with_the_same_tip_into_the_default_branch_proves_anything() {
        let prs = vec![pr(1, "ffffffffffffffffffffffffffffffffffffffff", "main"), pr(2, TIP, "release"), pr(3, TIP, "main")];
        assert_eq!(proves(&prs, TIP, "main").map(|p| p.number), Some(3));
        assert!(proves(&prs[..2], TIP, "main").is_none(), "right commit, wrong base");
        assert!(proves(&prs, "0123456789abcdef0123456789abcdef01234568", "main").is_none(), "the tip moved after the merge");
        assert!(proves(&prs, &TIP.to_uppercase(), "main").is_some());
        assert!(proves(&prs, "0123456", "main").is_none(), "an abbreviated id is not enough");
        assert!(proves(&[], TIP, "main").is_none());
    }
}
