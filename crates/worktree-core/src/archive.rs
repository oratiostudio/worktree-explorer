//! Is the repository archived on GitHub? Only built with the `archive-cleanup` feature.
//!
//! An archived repository is read-only on GitHub: nothing more can be pushed, so a branch or worktree that exists only
//! on this machine can never be published. That makes a *backup* (see `actions::archived_backup_cleanup`) the right
//! safety net before cleanup instead of "push it first". The answer is looked up inside that action, never passed in by
//! a caller, so a caller cannot fake it. This is a network call (`gh repo view`) and only ever happens on request.

use crate::gh::find_gh;
use crate::git;
use serde::Deserialize;
use std::process::Command;
use std::time::Duration;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct View {
    is_archived: bool,
}

/// Parse `gh repo view --json isArchived`. Anything but that object is an error, so an unexpected answer never counts as "archived".
pub fn parse(json: &str) -> Result<bool, String> {
    serde_json::from_str::<View>(json).map(|v| v.is_archived).map_err(|e| format!("unexpected output from gh: {e}"))
}

/// Ask GitHub, through `gh` run in the repository, whether the repository is archived. Read-only.
pub fn is_archived(repo: &str) -> Result<bool, String> {
    let mut c = Command::new(find_gh());
    // GH_REPO would override the repository gh finds from the folder, so a stray variable could make an unrelated repository answer
    c.current_dir(repo).env_remove("GH_REPO").args(["repo", "view", "--json", "isArchived"]);
    let o = git::exec(c, Duration::from_secs(30)).map_err(|e| format!("could not ask GitHub (is gh installed and signed in?): {e}"))?;
    if !o.ok {
        return Err(format!("gh could not look up the repository: {}", o.stderr.trim()));
    }
    parse(&o.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gh_output_and_rejects_anything_else() {
        assert_eq!(parse(r#"{"isArchived":true}"#), Ok(true));
        assert_eq!(parse(r#"{"isArchived":false}"#), Ok(false));
        assert!(parse("").is_err());
        assert!(parse("{}").is_err());
        assert!(parse(r#"{"isArchived":"true"}"#).is_err());
        assert!(parse("gh: not logged in").is_err());
    }
}
