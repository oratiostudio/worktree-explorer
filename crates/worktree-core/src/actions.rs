//! The only code that mutates a repository.
//!
//! Every action re-reads the repo and re-proves safety *at execution time*;
//! it never trusts what the UI believed a moment ago. Nothing here uses
//! `--force`, deletes remote branches, or touches a worktree that has
//! uncommitted/unpushed work, files git would silently discard, or a live
//! process inside. When a check cannot be performed, the action refuses.
//!
//! The one exception is `archived_backup_cleanup` (feature `archive-cleanup`): on a repository GitHub reports as
//! archived, nothing can ever be pushed, so it replaces "protect that work first" with a verified `git bundle` backup
//! and then removes what is left, including worktrees whose only change is uncommitted tracked edits.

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

/// Deletes a local branch that was squash- or rebase-merged through a GitHub pull request, which `delete_branch` cannot prove and
/// `delete_gone_branch` only allows with a warning. Needs the `pr-merge-check` feature, and makes one network call (`gh pr list`).
///
/// The proof is fetched here, at execution time, and never passed in: a merged pull request from this branch into the default
/// branch whose head commit equals the branch's current tip. If the tip moved after the merge, or `gh` cannot be asked, it refuses.
/// The default and current branches, a branch checked out in a worktree, and names that look like options are refused as everywhere else.
#[cfg(feature = "pr-merge-check")]
pub fn delete_branch_merged_by_pr(repo: &str, name: &str) -> ActionResult {
    delete_branch_merged_by_pr_with(repo, name, &crate::prmerge::lookup_gh)
}

/// The lookup is a parameter only so tests can stand in for GitHub. It is private, so no caller can supply its own evidence.
#[cfg(feature = "pr-merge-check")]
fn delete_branch_merged_by_pr_with(
    repo: &str,
    name: &str,
    lookup: &crate::prmerge::Lookup<'_>,
) -> ActionResult {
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
    let full_ref = format!("refs/heads/{name}");
    let tip = |repo: &str| git_mut(repo, &["rev-parse", "--verify", &full_ref]).unwrap_or_default().trim().to_string();
    let full = tip(repo);
    if full.is_empty() {
        return refuse("could not resolve the branch tip; not deleting");
    }
    if !full.starts_with(&b.sha) {
        return refuse("branch moved since it was checked; refresh and try again");
    }
    let prs = match lookup(repo, name) {
        Ok(p) => p,
        Err(e) => return refuse(format!("not deleting: could not confirm a merged pull request ({e})")),
    };
    let Some(pr) = crate::prmerge::proves(&prs, &full, &snap.default_branch) else {
        return refuse(format!(
            "not deleting: no merged pull request into {} has this branch's current commit as its head, so its latest commits may not have been merged",
            snap.default_branch
        ));
    };
    // Re-resolve right before deleting: if the branch moved while GitHub was being asked, stop.
    if tip(repo) != full {
        return refuse("branch moved while checking; refresh and try again");
    }
    match git_mut(repo, &["branch", "-D", "--", name]) {
        Ok(_) => ok(
            format!("deleted branch {name}, merged by pull request #{} into {}", pr.number, snap.default_branch),
            Some(format!("git -C {} branch {} {}", sh_quote(repo), sh_quote(name), full)),
        ),
        Err(e) => refuse(e),
    }
}

/// What `archived_backup_cleanup` is about to do, worked out before anything changes.
#[cfg(feature = "archive-cleanup")]
struct ArchivePlan {
    /// Non-main worktrees with an existing folder, and whether tracked changes must be saved as a patch first.
    worktrees: Vec<(git::Worktree, bool)>,
    /// True when some worktree folders are already gone, so git's bookkeeping needs pruning.
    stale: bool,
    /// Local branches to delete, with the commit each was at when planned.
    branches: Vec<(String, String)>,
}

/// Backs up every local branch with `git bundle`, then removes the worktrees and local branches of a repository that GitHub reports
/// as **archived**. Needs the `archive-cleanup` feature and makes one network call (`gh repo view`).
///
/// An archived repository accepts no more pushes, so unlike everywhere else "push it first" is not an option and local-only commits
/// would be lost for good. The safety net is therefore a backup, and the action refuses to delete anything until it exists and checks out:
///
/// 1. the caller acknowledged the warning, and GitHub says the repository is archived (asked here, never passed in);
/// 2. nothing is in the way: no locked worktree, no program running inside one, no merge conflict, and no untracked or ignored files
///    (a bundle holds commits, so those could not be restored). Any one of these refuses the whole operation before anything changes;
/// 3. `git bundle create --branches` writes every local branch into `backup_dir` (never inside the repository or a worktree), and
///    `git bundle verify` plus a comparison of every branch tip must pass;
/// 4. each worktree with tracked edits gets a `git diff HEAD --binary` patch next to the bundle, and the patch must be written.
///
/// Only then are worktrees removed (`--force` is used only for a worktree whose edits are saved in a patch) and local branches deleted
/// with `branch -D`. The default branch, the branch of the main checkout, remote branches and stashes are never touched. The result's
/// `undo` is a command that restores every branch from the bundle under `refs/heads/restored/`.
#[cfg(feature = "archive-cleanup")]
pub fn archived_backup_cleanup(repo: &str, backup_dir: &str, acknowledged: bool, ack_no_process_check: bool) -> ActionResult {
    archived_backup_cleanup_with(repo, backup_dir, acknowledged, ack_no_process_check, &crate::archive::is_archived)
}

/// The lookup is a parameter only so tests can stand in for GitHub. It is private, so no caller can supply its own evidence.
#[cfg(feature = "archive-cleanup")]
fn archived_backup_cleanup_with(
    repo: &str,
    backup_dir: &str,
    acknowledged: bool,
    ack_no_process_check: bool,
    is_archived: &dyn Fn(&str) -> Result<bool, String>,
) -> ActionResult {
    if !acknowledged {
        return refuse("this deletes branches and worktrees; it needs an explicit acknowledgement");
    }
    if backup_dir.trim().is_empty() || backup_dir.starts_with('-') {
        return refuse("choose a folder for the backup");
    }
    match is_archived(repo) {
        Ok(true) => {}
        Ok(false) => return refuse("not deleting: GitHub does not report this repository as archived, so the normal cleanup applies"),
        Err(e) => return refuse(format!("not deleting: could not confirm the repository is archived ({e})")),
    }
    let snap = match git::snapshot(repo) {
        Ok(s) => s,
        Err(e) => return refuse(e),
    };
    let plan = match archive_plan(&snap, ack_no_process_check) {
        Ok(p) => p,
        Err(m) => return refuse(m),
    };
    if plan.worktrees.is_empty() && !plan.stale && plan.branches.is_empty() {
        return ok("nothing to clean up", None);
    }

    // --- the backup, checked before anything is removed
    let dir = Path::new(backup_dir);
    if let Err(e) = std::fs::create_dir_all(dir) {
        return refuse(format!("cannot create the backup folder: {e}"));
    }
    let dir_canon = canon(backup_dir);
    let inside = |root: &str| {
        let r = canon(root);
        dir_canon == r || dir_canon.starts_with(&format!("{}/", r.trim_end_matches('/')))
    };
    if inside(repo) || plan.worktrees.iter().any(|(w, _)| inside(&w.path)) {
        return refuse("the backup folder must be outside the repository and its worktrees, which are about to be cleaned");
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let safe_name: String = snap.name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let bundle = format!("{}/{safe_name}-{stamp}.bundle", dir_canon.trim_end_matches('/'));
    if let Err(e) = git_mut(repo, &["bundle", "create", &bundle, "--branches"]) {
        return refuse(format!("backup failed, nothing was deleted: {e}"));
    }
    if let Err(e) = git_mut(repo, &["bundle", "verify", &bundle]) {
        return refuse(format!("the backup did not verify, nothing was deleted: {e}"));
    }
    let heads = match git_mut(repo, &["bundle", "list-heads", &bundle]) {
        Ok(h) => h,
        Err(e) => return refuse(format!("could not read the backup back, nothing was deleted: {e}")),
    };
    for (name, tip) in &plan.branches {
        // the snapshot holds abbreviated ids; the bundle lists full ones
        let tail = format!(" refs/heads/{name}");
        if !heads.lines().any(|l| l.trim().starts_with(tip.as_str()) && l.trim().ends_with(&tail)) {
            return refuse(format!("the backup does not contain {name} at {tip}, nothing was deleted"));
        }
    }
    let mut patches: Vec<String> = Vec::new();
    for (w, needs_patch) in &plan.worktrees {
        if !*needs_patch {
            continue;
        }
        let safe: String = w.name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        let patch = format!("{}/{safe_name}-{stamp}-{safe}.patch", dir_canon.trim_end_matches('/'));
        let diff = match git::run_bytes(&w.path, &["diff", "HEAD", "--binary"], Duration::from_secs(120)) {
            Ok(d) => d,
            Err(e) => return refuse(format!("could not save the changes in {}, nothing was deleted: {e}", w.name)),
        };
        if let Err(e) = std::fs::write(&patch, &diff) {
            return refuse(format!("could not write {patch}, nothing was deleted: {e}"));
        }
        if std::fs::metadata(&patch).map(|m| m.len()).ok() != Some(diff.len() as u64) {
            return refuse(format!("the saved changes for {} are incomplete, nothing was deleted", w.name));
        }
        patches.push(patch);
    }

    // --- now clean up; the backup exists and was verified
    let mut notes: Vec<String> = Vec::new();
    let (mut removed_wt, mut deleted_br) = (0usize, 0usize);
    for (w, needs_patch) in &plan.worktrees {
        let force: &[&str] = if *needs_patch { &["--force"] } else { &[] };
        let mut args = vec!["worktree", "remove"];
        args.extend_from_slice(force);
        args.extend(["--", &w.path]);
        match git_mut(repo, &args) {
            Ok(_) => removed_wt += 1,
            Err(e) => notes.push(format!("could not remove worktree {}: {e}", w.name)),
        }
    }
    if plan.stale {
        match git_mut(repo, &["worktree", "prune"]) {
            Ok(_) => {}
            Err(e) => notes.push(format!("could not prune stale worktree records: {e}")),
        }
    }
    for (name, tip) in &plan.branches {
        let full_ref = format!("refs/heads/{name}");
        let now = git_mut(repo, &["rev-parse", "--verify", &full_ref]).unwrap_or_default().trim().to_string();
        if !now.starts_with(tip.as_str()) {
            notes.push(format!("kept {name}: it moved since the backup"));
            continue;
        }
        match git_mut(repo, &["branch", "-D", "--", name]) {
            Ok(_) => deleted_br += 1,
            Err(e) => notes.push(format!("could not delete {name}: {e}")),
        }
    }

    let mut message = format!(
        "removed {removed_wt} worktree(s) and deleted {deleted_br} local branch(es) of an archived repository. Backup: {bundle}"
    );
    if !patches.is_empty() {
        message.push_str(&format!(". Uncommitted changes saved as: {}", patches.join(", ")));
    }
    if !notes.is_empty() {
        message.push_str(&format!(". Not everything went through: {}", notes.join("; ")));
    }
    let undo = format!("git -C {} fetch {} 'refs/heads/*:refs/heads/restored/*'", sh_quote(repo), sh_quote(&bundle));
    ActionResult { ok: notes.is_empty(), message, undo: Some(undo) }
}

/// Everything that could make `archived_backup_cleanup` unsafe, collected so the whole operation is refused before anything changes.
#[cfg(feature = "archive-cleanup")]
fn archive_plan(snap: &git::Snapshot, ack_no_process_check: bool) -> Result<ArchivePlan, String> {
    let mut problems: Vec<String> = Vec::new();
    let mut worktrees = Vec::new();
    let mut stale = false;
    let mut stale_paths: Vec<String> = Vec::new();
    for w in snap.worktrees.iter().filter(|w| !w.is_main) {
        if let Some(reason) = &w.locked {
            problems.push(format!("{} is locked ({reason}); unlock it with git first", w.name));
            continue;
        }
        if w.missing || w.prunable.is_some() {
            stale = true;
            stale_paths.push(canon(&w.path));
            continue;
        }
        if w.dirty.conflicted > 0 {
            problems.push(format!("{} has unresolved merge conflicts", w.name));
        }
        if w.dirty.untracked > 0 || !w.ignored_files.is_empty() {
            problems.push(format!(
                "{} has untracked or ignored files that a backup of commits cannot hold; copy or remove them yourself first",
                w.name
            ));
        }
        if let Err(m) = process_guard(&w.path, ack_no_process_check) {
            problems.push(format!("{}: {m}", w.name));
        }
        let needs_patch = w.dirty.staged > 0 || w.dirty.modified > 0;
        worktrees.push((w.clone(), needs_patch));
    }
    if !problems.is_empty() {
        return Err(format!("not deleting anything: {}", problems.join("; ")));
    }
    let branches = snap
        .branches
        .iter()
        .filter(|b| !b.is_default && !b.is_current && !b.name.starts_with('-'))
        .filter(|b| match &b.worktree {
            // a branch held by a worktree can go once that worktree is removed; one held by the main checkout never can
            Some(path) => stale_paths.contains(&canon(path)) || worktrees.iter().any(|(w, _)| canon(&w.path) == canon(path)),
            None => true,
        })
        .map(|b| (b.name.clone(), b.sha.clone()))
        .collect::<Vec<_>>();
    Ok(ArchivePlan { worktrees, stale, branches })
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

#[cfg(all(test, feature = "pr-merge-check"))]
mod pr_merge_tests {
    use super::*;
    use crate::prmerge::MergedPr;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn g(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A repo with an origin where `squashed` was merged into main as a different commit (a squash merge), and the branch kept locally.
    fn fixture(tag: &str) -> (PathBuf, PathBuf, String) {
        let root = std::env::temp_dir().join(format!("wc-prmerge-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (origin, repo) = (root.join("origin.git"), root.join("repo"));
        std::fs::create_dir_all(&repo).unwrap();
        g(&root, &["init", "-q", "--bare", origin.to_str().unwrap()]);
        g(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        g(&repo, &["add", "."]);
        g(&repo, &["commit", "-q", "-m", "init"]);
        g(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        g(&repo, &["push", "-q", "-u", "origin", "main"]);
        g(&repo, &["remote", "set-head", "origin", "main"]);
        g(&repo, &["checkout", "-q", "-b", "squashed"]);
        std::fs::write(repo.join("b.txt"), "feature\n").unwrap();
        g(&repo, &["add", "."]);
        g(&repo, &["commit", "-q", "-m", "feature part one"]);
        std::fs::write(repo.join("d.txt"), "more\n").unwrap();
        g(&repo, &["add", "."]);
        g(&repo, &["commit", "-q", "-m", "feature part two"]);
        let tip = g(&repo, &["rev-parse", "HEAD"]);
        g(&repo, &["checkout", "-q", "main"]);
        // the squash merge: both commits folded into one different commit, so git cannot see the branch as merged
        std::fs::write(repo.join("b.txt"), "feature\n").unwrap();
        std::fs::write(repo.join("d.txt"), "more\n").unwrap();
        g(&repo, &["add", "."]);
        g(&repo, &["commit", "-q", "-m", "feature (#9)"]);
        g(&repo, &["push", "-q", "origin", "main"]);
        (root, repo, tip)
    }

    fn pr(oid: &str, base: &str) -> Vec<MergedPr> {
        vec![MergedPr { number: 9, head_ref_oid: oid.into(), base_ref_name: base.into() }]
    }

    fn branch_exists(repo: &Path, name: &str) -> bool {
        !g(repo, &["branch", "--list", name]).is_empty()
    }

    #[test]
    fn deletes_a_branch_whose_exact_tip_was_merged_by_a_pull_request_and_returns_a_working_undo() {
        let (root, repo, tip) = fixture("ok");
        let r = repo.to_str().unwrap();
        assert!(!delete_branch(r, "squashed").ok, "git alone cannot prove a squash merge");
        let res = delete_branch_merged_by_pr_with(r, "squashed", &|_, _| Ok(pr(&tip, "main")));
        assert!(res.ok, "{}", res.message);
        assert!(res.message.contains("pull request #9"), "{}", res.message);
        assert!(!branch_exists(&repo, "squashed"));
        let undo = res.undo.unwrap();
        assert!(undo.contains(&tip), "{undo}");
        g(&repo, &["branch", "squashed", &tip]);
        assert!(branch_exists(&repo, "squashed"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn refuses_without_proof_and_leaves_the_branch_alone() {
        let (root, repo, tip) = fixture("no");
        let r = repo.to_str().unwrap();
        let other = "ffffffffffffffffffffffffffffffffffffffff";
        let cases: Vec<(&str, Result<Vec<MergedPr>, String>)> = vec![
            ("no merged pull request", Ok(vec![])),
            ("branch moved after the merge (different head)", Ok(pr(other, "main"))),
            ("merged into another branch", Ok(pr(&tip, "release"))),
            ("gh unavailable", Err("gh not found".into())),
            ("gh output not understood", Err("unexpected output from gh".into())),
        ];
        for (why, answer) in cases {
            let res = delete_branch_merged_by_pr_with(r, "squashed", &|_, _| answer.clone());
            assert!(!res.ok && res.undo.is_none(), "{why}: {}", res.message);
            assert!(branch_exists(&repo, "squashed"), "{why}: branch must survive");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_commit_added_after_the_merge_is_not_covered_by_the_pull_request() {
        let (root, repo, tip) = fixture("moved");
        let r = repo.to_str().unwrap();
        g(&repo, &["checkout", "-q", "squashed"]);
        std::fs::write(repo.join("c.txt"), "later\n").unwrap();
        g(&repo, &["add", "."]);
        g(&repo, &["commit", "-q", "-m", "work after the merge"]);
        g(&repo, &["checkout", "-q", "main"]);
        let res = delete_branch_merged_by_pr_with(r, "squashed", &|_, _| Ok(pr(&tip, "main")));
        assert!(!res.ok && res.message.contains("latest commits may not have been merged"), "{}", res.message);
        assert!(branch_exists(&repo, "squashed"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_default_current_checked_out_and_option_like_branches_are_refused_even_with_a_matching_pull_request() {
        let (root, repo, tip) = fixture("guards");
        let r = repo.to_str().unwrap();
        let main_tip = g(&repo, &["rev-parse", "HEAD"]);
        let yes = |oid: String| move |_: &str, _: &str| Ok(pr(&oid, "main"));
        assert!(!delete_branch_merged_by_pr_with(r, "main", &yes(main_tip.clone())).ok, "default");
        assert!(!delete_branch_merged_by_pr_with(r, "--force", &yes(tip.clone())).ok, "option-like");
        assert!(!delete_branch_merged_by_pr_with(r, "nope", &yes(tip.clone())).ok, "unknown");
        g(&repo, &["checkout", "-q", "squashed"]);
        assert!(!delete_branch_merged_by_pr_with(r, "squashed", &yes(tip.clone())).ok, "current");
        g(&repo, &["checkout", "-q", "main"]);
        let wt = repo.parent().unwrap().join("wt");
        g(&repo, &["worktree", "add", "-q", wt.to_str().unwrap(), "squashed"]);
        let res = delete_branch_merged_by_pr_with(r, "squashed", &yes(tip));
        assert!(!res.ok && res.message.contains("checked out in a worktree"), "{}", res.message);
        assert!(branch_exists(&repo, "squashed") && wt.exists());
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(all(test, feature = "archive-cleanup"))]
mod archive_tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn g(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn commit(repo: &Path, file: &str, body: &str, msg: &str) {
        std::fs::write(repo.join(file), body).unwrap();
        g(repo, &["add", "."]);
        g(repo, &["commit", "-q", "-m", msg]);
    }

    struct Fx {
        root: PathBuf,
        repo: PathBuf,
        wt: PathBuf,
        backups: PathBuf,
    }

    impl Fx {
        fn r(&self) -> &str {
            self.repo.to_str().unwrap()
        }
        fn b(&self) -> &str {
            self.backups.to_str().unwrap()
        }
        fn branch_exists(&self, name: &str) -> bool {
            !g(&self.repo, &["branch", "--list", name]).is_empty()
        }
        fn bundles(&self) -> Vec<PathBuf> {
            std::fs::read_dir(&self.backups)
                .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "bundle")).collect())
                .unwrap_or_default()
        }
    }

    impl Drop for Fx {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// main (pushed); `local-only` with two commits that were never pushed; a worktree `wt` on `wt-branch` with one tracked edit and one tracked deletion.
    fn fixture(tag: &str) -> Fx {
        let root = std::env::temp_dir().join(format!("wc-archive-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (origin, repo, wt, backups) = (root.join("origin.git"), root.join("repo"), root.join("wt"), root.join("backups"));
        std::fs::create_dir_all(&repo).unwrap();
        g(&root, &["init", "-q", "--bare", origin.to_str().unwrap()]);
        g(&repo, &["init", "-q", "-b", "main"]);
        commit(&repo, "a.txt", "1\n", "init");
        commit(&repo, "gone.txt", "will be deleted\n", "add gone.txt");
        g(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        g(&repo, &["push", "-q", "-u", "origin", "main"]);
        g(&repo, &["remote", "set-head", "origin", "main"]);
        g(&repo, &["checkout", "-q", "-b", "local-only"]);
        commit(&repo, "b.txt", "one\n", "local one");
        commit(&repo, "c.txt", "two\n", "local two");
        g(&repo, &["checkout", "-q", "main"]);
        g(&repo, &["worktree", "add", "-q", "-b", "wt-branch", wt.to_str().unwrap(), "main"]);
        std::fs::write(wt.join("a.txt"), "edited in the worktree\n").unwrap();
        std::fs::remove_file(wt.join("gone.txt")).unwrap();
        Fx { root, repo, wt, backups }
    }

    fn archived(_: &str) -> Result<bool, String> {
        Ok(true)
    }

    #[test]
    fn backs_everything_up_then_cleans_an_archived_repo_and_the_undo_restores_it() {
        let fx = fixture("ok");
        let tip = g(&fx.repo, &["rev-parse", "local-only"]);
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(res.ok, "{}", res.message);

        assert!(!fx.branch_exists("local-only") && !fx.branch_exists("wt-branch"), "branches deleted");
        assert!(fx.branch_exists("main"), "the default branch is never touched");
        assert!(!fx.wt.exists(), "worktree removed");
        let bundles = fx.bundles();
        assert_eq!(bundles.len(), 1, "one bundle written");
        g(&fx.repo, &["bundle", "verify", bundles[0].to_str().unwrap()]);

        let patches: Vec<_> = std::fs::read_dir(&fx.backups).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "patch")).collect();
        assert_eq!(patches.len(), 1, "the worktree's tracked changes were saved");
        let patch = std::fs::read_to_string(&patches[0]).unwrap();
        assert!(patch.contains("edited in the worktree") && patch.contains("deleted file mode"), "{patch}");

        // the undo brings the local-only commits back
        let undo = res.undo.unwrap();
        assert!(undo.contains("fetch") && undo.contains(".bundle"), "{undo}");
        g(&fx.repo, &["fetch", "-q", bundles[0].to_str().unwrap(), "refs/heads/*:refs/heads/restored/*"]);
        assert_eq!(g(&fx.repo, &["rev-parse", "restored/local-only"]), tip);
    }

    #[test]
    fn refuses_unless_github_says_archived_and_changes_nothing() {
        let cases: Vec<(&str, Result<bool, String>)> =
            vec![("not archived", Ok(false)), ("gh unavailable", Err("gh not found".into())), ("gh not understood", Err("unexpected output from gh".into()))];
        for (why, answer) in cases {
            let fx = fixture("notarch");
            let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &|_| answer.clone());
            assert!(!res.ok && res.undo.is_none(), "{why}: {}", res.message);
            assert!(fx.branch_exists("local-only") && fx.wt.exists() && fx.bundles().is_empty(), "{why}: nothing may change");
        }
    }

    #[test]
    fn refuses_without_the_acknowledgement() {
        let fx = fixture("noack");
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), false, true, &archived);
        assert!(!res.ok, "{}", res.message);
        assert!(fx.branch_exists("local-only") && fx.wt.exists() && fx.bundles().is_empty());
    }

    #[test]
    fn untracked_or_ignored_files_in_a_worktree_refuse_the_whole_operation_before_any_backup_or_deletion() {
        let fx = fixture("untracked");
        std::fs::write(fx.wt.join("scratch.txt"), "not in any commit\n").unwrap();
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(!res.ok && res.message.contains("untracked or ignored"), "{}", res.message);
        assert!(fx.branch_exists("local-only") && fx.branch_exists("wt-branch") && fx.wt.exists(), "nothing may change");
        assert!(fx.bundles().is_empty(), "no backup is made for a refused plan");
    }

    #[test]
    fn a_locked_worktree_refuses_the_whole_operation() {
        let fx = fixture("locked");
        g(&fx.repo, &["worktree", "lock", "--reason", "in use", fx.wt.to_str().unwrap()]);
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(!res.ok && res.message.contains("locked"), "{}", res.message);
        assert!(fx.branch_exists("local-only") && fx.wt.exists());
    }

    #[test]
    fn the_backup_folder_may_not_be_inside_the_repository_or_a_worktree() {
        let fx = fixture("inside");
        for dir in [fx.repo.join("backups"), fx.wt.join("backups")] {
            let res = archived_backup_cleanup_with(fx.r(), dir.to_str().unwrap(), true, true, &archived);
            assert!(!res.ok && res.message.contains("outside the repository"), "{}", res.message);
            assert!(fx.branch_exists("local-only") && fx.wt.exists());
        }
    }

    #[test]
    fn the_branch_of_the_main_checkout_survives() {
        let fx = fixture("current");
        g(&fx.repo, &["checkout", "-q", "local-only"]);
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(res.ok, "{}", res.message);
        assert!(fx.branch_exists("local-only"), "checked out in the main checkout, so it stays");
        assert!(!fx.branch_exists("wt-branch"));
    }

    #[test]
    fn a_stale_worktree_record_is_pruned() {
        let fx = fixture("stale");
        g(&fx.repo, &["worktree", "add", "-q", "-b", "gone-wt", fx.root.join("gone").to_str().unwrap(), "main"]);
        std::fs::remove_dir_all(fx.root.join("gone")).unwrap();
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(res.ok, "{}", res.message);
        assert!(!g(&fx.repo, &["worktree", "list"]).contains("gone"), "stale record pruned");
        assert!(!fx.branch_exists("gone-wt"));
    }
}
