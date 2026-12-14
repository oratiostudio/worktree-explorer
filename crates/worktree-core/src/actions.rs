//! The only code that mutates a repository.
//!
//! Every action re-reads the repo and re-proves safety *at execution time*;
//! it never trusts what the UI believed a moment ago. Nothing here uses
//! `--force`, deletes remote branches, or touches a worktree that has
//! uncommitted/unpushed work, files git would silently discard, or a live
//! process inside. When a check cannot be performed, the action refuses.

use crate::{git, proc};
use serde::Serialize;
use std::path::Path;
use std::time::Duration;

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ActionResult {
    pub ok: bool,
    pub message: String,
    /// Command that restores what was removed, when one exists.
    pub undo: Option<String>,
}

fn ok(message: impl Into<String>, undo: Option<String>) -> ActionResult {
    ActionResult { ok: true, message: message.into(), undo }
}
fn refuse(message: impl Into<String>) -> ActionResult {
    ActionResult { ok: false, message: message.into(), undo: None }
}

fn git_mut(dir: &str, args: &[&str]) -> Result<String, String> {
    git::run_mut(dir, args, Duration::from_secs(60))
}

fn canon(p: &str) -> String {
    git::norm_path(Path::new(p))
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Refuse (or require acknowledgement) when programs may be using the worktree.
fn process_guard(path: &str, ack_no_check: bool) -> Result<(), String> {
    match proc::active(&[path.to_string()]) {
        Ok(live) if live.is_empty() => Ok(()),
        Ok(live) => {
            let names: Vec<String> = live.iter().map(|p| format!("{} (pid {})", p.label, p.pid)).collect();
            Err(format!("refusing: still in use by {}", names.join(", ")))
        }
        Err(e) if ack_no_check => {
            let _ = e;
            Ok(())
        }
        Err(e) => Err(format!(
            "refusing: cannot check whether programs are running inside this worktree ({e}). \
             Confirm nothing is using it and try again with the acknowledgement."
        )),
    }
}

pub fn remove_worktree(repo: &str, path: &str, ack_no_process_check: bool) -> ActionResult {
    let snap = match git::snapshot(repo) {
        Ok(s) => s,
        Err(e) => return refuse(e),
    };
    let target = canon(path);
    let Some(w) = snap.worktrees.iter().find(|w| canon(&w.path) == target) else {
        return refuse("that path is not a worktree of this repository");
    };
    if w.is_main {
        return refuse("refusing to remove the main checkout");
    }
    if let Some(reason) = &w.locked {
        return refuse(format!("worktree is locked ({reason}); unlock it with git first"));
    }

    // Directory already gone: only git's bookkeeping is left.
    if w.missing || w.prunable.is_some() {
        return prune_checked(repo, &snap.worktrees, &w.name);
    }

    if w.status != "SAFE" && w.status != "ABANDONED" {
        return refuse(format!("refusing: worktree is {} ({}). Protect that work first.", w.status, w.reasons.join("; ")));
    }
    // `git worktree remove` happily deletes gitignored files (.env, local databases, ...).
    if !w.ignored_files.is_empty() {
        return refuse(format!(
            "refusing: contains ignored files that git would delete: {}. Copy or remove them yourself first.",
            w.ignored_files.join(", ")
        ));
    }
    if let Err(m) = process_guard(&w.path, ack_no_process_check) {
        return refuse(m);
    }

    let restore_ref = w.branch.clone().unwrap_or_else(|| w.head.clone());
    // Re-check immediately before acting to narrow the window for a program starting in between.
    if let Err(m) = process_guard(&w.path, ack_no_process_check) {
        return refuse(m);
    }
    match git_mut(repo, &["worktree", "remove", "--", &w.path]) {
        Ok(_) => ok(
            format!("removed worktree {}", w.name),
            Some(format!("git -C {} worktree add {} {}", sh_quote(repo), sh_quote(&w.path), sh_quote(&restore_ref))),
        ),
        Err(e) => refuse(e),
    }
}

/// `git worktree prune` drops *every* stale record. A worktree on an unmounted external or
/// network drive looks "missing" too, so refuse unless each stale entry's parent folder exists
/// (i.e. the folder was really deleted, not merely unreachable).
fn prune_checked(repo: &str, worktrees: &[git::Worktree], label: &str) -> ActionResult {
    let stale: Vec<&git::Worktree> = worktrees.iter().filter(|w| !w.is_main && (w.missing || w.prunable.is_some())).collect();
    for w in &stale {
        let parent_ok = Path::new(&w.path).parent().map(|p| p.exists()).unwrap_or(false);
        if !parent_ok {
            return refuse(format!(
                "refusing to prune: {} lives under a folder that is also missing (unmounted drive?). Reconnect it, or run `git worktree prune` yourself.",
                w.name
            ));
        }
    }
    match git_mut(repo, &["worktree", "prune"]) {
        Ok(_) => ok(
            format!("pruned {} stale worktree record(s) including {label} — git bookkeeping only; branches and commits are untouched", stale.len()),
            None,
        ),
        Err(e) => refuse(e),
    }
}

pub fn delete_branch(repo: &str, name: &str) -> ActionResult {
    let snap = match git::snapshot(repo) {
        Ok(s) => s,
        Err(e) => return refuse(e),
    };
    let Some(b) = snap.branches.iter().find(|b| b.name == name) else {
        return refuse("branch not found");
    };
    if name.starts_with('-') {
        return refuse("refusing a branch name that looks like an option");
    }
    if b.is_default || b.is_current {
        return refuse("refusing to delete the default or current branch");
    }
    if let Some(wt) = &b.worktree {
        return refuse(format!("branch is checked out in a worktree ({wt}); remove that first"));
    }
    if b.action != "Delete" || !b.deletable {
        return refuse(format!("not provably safe to delete: {}", b.rationale));
    }
    let full_ref = format!("refs/heads/{name}");
    let full = git_mut(repo, &["rev-parse", "--verify", &full_ref]).unwrap_or_default().trim().to_string();
    if full.is_empty() {
        return refuse("could not resolve the branch tip; not deleting");
    }
    // Re-resolve right before deleting: if the branch moved since we proved it safe, stop.
    if !full.starts_with(&b.sha) {
        return refuse("branch moved since it was checked; refresh and try again");
    }
    // -d refuses anything unmerged; -D is only reached for branches whose every commit has a
    // patch-equivalent in the default branch and that contain no merge commits (re-proved above).
    let flag = if b.merged { "-d" } else { "-D" };
    match git_mut(repo, &["branch", flag, "--", name]) {
        Ok(_) => ok(
            format!("deleted branch {name}"),
            Some(format!("git -C {} branch {} {}", sh_quote(repo), sh_quote(name), full)),
        ),
        Err(e) => refuse(e),
    }
}

/// Deletes a local branch whose upstream was deleted on the remote and that is not provably merged, which
/// `delete_branch` refuses. This is the one place a branch with commits of its own can go, so it needs the
/// caller to say the person was warned (`acknowledged`), re-proves that the branch is what was shown, and
/// returns a command that recreates it at the same commit. Only a branch whose status is "gone" qualifies;
/// the default, the current and any branch checked out in a worktree are refused as everywhere else.
pub fn delete_gone_branch(repo: &str, name: &str, acknowledged: bool) -> ActionResult {
    if !acknowledged {
        return refuse("this deletes commits that may exist nowhere else; it needs an explicit acknowledgement");
    }
    if name.starts_with('-') {
        return refuse("refusing a branch name that looks like an option");
    }
    let snap = match git::snapshot(repo) {
        Ok(s) => s,
        Err(e) => return refuse(e),
    };
    let Some(b) = snap.branches.iter().find(|b| b.name == name) else {
        return refuse("branch not found");
    };
    if b.is_default || b.is_current {
        return refuse("refusing to delete the default or current branch");
    }
    if let Some(wt) = &b.worktree {
        return refuse(format!("branch is checked out in a worktree ({wt}); remove that first"));
    }
    if !b.upstream_gone || b.action != "Review" {
        return refuse(format!("only a branch whose upstream was deleted can be removed this way ({})", b.rationale));
    }
    let full_ref = format!("refs/heads/{name}");
    let full = git_mut(repo, &["rev-parse", "--verify", &full_ref]).unwrap_or_default().trim().to_string();
    if full.is_empty() {
        return refuse("could not resolve the branch tip; not deleting");
    }
    if !full.starts_with(&b.sha) {
        return refuse("branch moved since it was checked; refresh and try again");
    }
    match git_mut(repo, &["branch", "-D", "--", name]) {
        Ok(_) => ok(
            format!(
                "deleted branch {name}, which had {} commit(s) not in {} (upstream was already gone)",
                b.ahead_main, snap.base
            ),
            Some(format!("git -C {} branch {} {}", sh_quote(repo), sh_quote(name), full)),
        ),
        Err(e) => refuse(e),
    }
}

pub fn prune_worktrees(repo: &str) -> ActionResult {
    let snap = match git::snapshot(repo) {
        Ok(s) => s,
        Err(e) => return refuse(e),
    };
    if !snap.worktrees.iter().any(|w| !w.is_main && (w.missing || w.prunable.is_some())) {
        return ok("nothing to prune", None);
    }
    prune_checked(repo, &snap.worktrees, "the selected entries")
}

pub fn fetch(repo: &str) -> ActionResult {
    if !Path::new(repo).is_dir() {
        return refuse("repository path does not exist");
    }
    match git::run_mut(repo, &["fetch", "--all", "--prune"], Duration::from_secs(180)) {
        Ok(out) => ok(if out.is_empty() { "already up to date".to_string() } else { out }, None),
        Err(e) => refuse(e),
    }
}
