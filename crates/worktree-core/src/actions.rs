//! The only code that mutates a repository.
//!
//! Every action re-reads the repo and re-proves safety *at execution time*;
//! it never trusts what the UI believed a moment ago. Nothing here uses
//! `--force`, deletes remote branches, or touches a worktree that has
//! uncommitted/unpushed work, files git would silently discard, or a live
//! process inside (`pull_worktree`, which only fast-forwards, ignores idle shells). When a check cannot be performed, the action refuses.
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

/// One word of an undo command: a fixed word that never needs quoting (`git`, `-C`, a full commit id), or a value (a path, a branch
/// name, a refspec) that is quoted for the shell.
enum Word<'a> {
    Lit(&'a str),
    Val(&'a str),
}

/// An undo command the person can paste into the shell they actually use: POSIX `sh` quoting on Unix; on Windows a form that works in
/// both cmd and PowerShell where one exists (see `windows_command`). None when no form can be written safely.
fn undo_command(words: &[Word]) -> Option<String> {
    if cfg!(windows) {
        windows_command(words)
    } else {
        Some(posix_command(words))
    }
}

/// A successful result with its undo command, or, when none can be written safely, the plain facts needed to restore by hand.
fn ok_with_undo(message: String, undo: Option<String>, by_hand: impl FnOnce() -> String) -> ActionResult {
    match undo {
        Some(u) => ok(message, Some(u)),
        None => ok(format!("{message}. No undo command can be written safely for this shell; to restore it, {}", by_hand()), None),
    }
}

fn posix_command(words: &[Word]) -> String {
    words.iter().map(|w| match w {
        Word::Lit(s) => s.to_string(),
        Word::Val(s) => sh_quote(s),
    }).collect::<Vec<_>>().join(" ")
}

/// cmd knows no single quotes, so values are double-quoted, which cmd and PowerShell read alike (a `*` or `:` in a refspec needs nothing
/// more). Backslashes become forward slashes, which git accepts, so a path ending in one cannot escape the closing quote in Windows
/// PowerShell 5.1. Inside double quotes PowerShell still expands `$` and a backtick and ends the string at a typographic double quote,
/// cmd expands `%`, and a double quote or a control character cannot be passed through both shells unchanged (Windows PowerShell 5.1
/// hands an embedded `"` to git unescaped). A value with any of those has no form that is right in both shells, and a command that is
/// right in only one would fail or restore the wrong name in the other, so then there is no command (None) and the caller says how to
/// restore by hand. Typographic single quotes are ordinary characters inside double quotes in both shells.
fn windows_command(words: &[Word]) -> Option<String> {
    let unsafe_char = |c: char| c.is_control() || matches!(c, '"' | '%' | '$' | '`' | '\u{201C}' | '\u{201D}' | '\u{201E}');
    if words.iter().any(|w| matches!(w, Word::Val(v) if v.chars().any(unsafe_char))) {
        return None;
    }
    Some(words.iter().map(|w| match w {
        Word::Lit(s) => s.to_string(),
        Word::Val(s) => format!("\"{}\"", s.replace('\\', "/")),
    }).collect::<Vec<_>>().join(" "))
}

/// Refuse (or require acknowledgement) when programs may be using the worktree.
fn process_guard(path: &str, ack_no_check: bool) -> Result<(), String> {
    process_guard_with(path, ack_no_check, false)
}

/// `strict`: a partial `lsof` list counts as "cannot check" (the archive cleanup, which removes worktrees with `--force`). Either way the
/// guard form is used, which never trusts a PATH folder when the repository cannot be described.
fn process_guard_with(path: &str, ack_no_check: bool, strict: bool) -> Result<(), String> {
    let found = if strict { proc::active_strict(&[path.to_string()]) } else { proc::active_guard(&[path.to_string()]) };
    match found {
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
        Ok(_) => ok_with_undo(
            format!("removed worktree {}", w.name),
            undo_command(&[Word::Lit("git"), Word::Lit("-C"), Word::Val(repo), Word::Lit("worktree"), Word::Lit("add"), Word::Val(&w.path), Word::Val(&restore_ref)]),
            || format!("add a worktree at {} for {restore_ref}", w.path),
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
        let parent_ok = Path::new(&w.path).parent().and_then(|p| exists_strict(&p.to_string_lossy()).ok()).unwrap_or(false);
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
        Ok(_) => ok_with_undo(
            format!("deleted branch {name}"),
            undo_command(&[Word::Lit("git"), Word::Lit("-C"), Word::Val(repo), Word::Lit("branch"), Word::Val(name), Word::Lit(&full)]),
            || format!("create branch {name} at {full}"),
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
        Ok(_) => ok_with_undo(
            format!(
                "deleted branch {name}, which had {} commit(s) not in {} (upstream was already gone)",
                b.ahead_main, snap.base
            ),
            undo_command(&[Word::Lit("git"), Word::Lit("-C"), Word::Val(repo), Word::Lit("branch"), Word::Val(name), Word::Lit(&full)]),
            || format!("create branch {name} at {full}"),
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
        Ok(_) => ok_with_undo(
            format!("deleted branch {name}, merged by pull request #{} into {}", pr.number, snap.default_branch),
            undo_command(&[Word::Lit("git"), Word::Lit("-C"), Word::Val(repo), Word::Lit("branch"), Word::Val(name), Word::Lit(&full)]),
            || format!("create branch {name} at {full}"),
        ),
        Err(e) => refuse(e),
    }
}

/// What `archived_backup_cleanup` is about to do, worked out before anything changes.
#[cfg(feature = "archive-cleanup")]
struct ArchivePlan {
    /// Non-main worktrees with an existing folder.
    worktrees: Vec<git::Worktree>,
    /// True when some worktree folders are already gone, so git's bookkeeping needs pruning.
    stale: bool,
    /// Where those missing worktrees were. The backup may not go under them either: the record is about to be pruned.
    stale_paths: Vec<String>,
    /// The full HEAD each of those records had when planned (same order), to recognise the same record later.
    stale_heads: Vec<String>,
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
/// with `update-ref -d` against the exact backed-up commit, so a branch that moved in between is kept. The default branch, the branch of the main checkout, remote branches and stashes are never touched. The result's
/// `undo` is a command that restores every branch from the bundle under `refs/heads/restored/`.
#[cfg(feature = "archive-cleanup")]
pub fn archived_backup_cleanup(repo: &str, backup_dir: &str, acknowledged: bool, ack_no_process_check: bool) -> ActionResult {
    archived_backup_cleanup_with(repo, backup_dir, acknowledged, ack_no_process_check, &crate::archive::lookup)
}

/// The lookup is a parameter only so tests can stand in for GitHub. It is private, so no caller can supply its own evidence.
#[cfg(feature = "archive-cleanup")]
fn archived_backup_cleanup_with(
    repo: &str,
    backup_dir: &str,
    acknowledged: bool,
    ack_no_process_check: bool,
    lookup: &dyn Fn(&str) -> Result<crate::archive::RepoInfo, String>,
) -> ActionResult {
    if !acknowledged {
        return refuse("this deletes branches and worktrees; it needs an explicit acknowledgement");
    }
    if backup_dir.trim().is_empty() || backup_dir.starts_with('-') || Path::new(backup_dir).components().any(|c| c == std::path::Component::ParentDir) {
        return refuse("choose a folder for the backup (without `..` in the path)");
    }
    let github_default = match lookup(repo) {
        Ok(i) if i.archived => i.default_branch,
        Ok(_) => return refuse("not deleting: GitHub does not report this repository as archived, so the normal cleanup applies"),
        Err(e) => return refuse(format!("not deleting: could not confirm the repository is archived ({e})")),
    };
    let keys = match config_keys(repo) {
        Ok(k) => k,
        Err(e) => return refuse(format!("not deleting: {e}")),
    };
    match incomplete_history(repo, &keys) {
        Ok(None) => {}
        Ok(Some(what)) => return refuse(format!("not deleting: this is {what}, so a branch bundle would not be self-contained and could not restore its history elsewhere")),
        Err(e) => return refuse(format!("not deleting: {e}")),
    }
    let snap = match git::snapshot_unfiltered(repo) {
        Ok(s) => s,
        Err(e) => return refuse(e),
    };
    let plan = match archive_plan(repo, &snap, github_default.as_deref(), ack_no_process_check) {
        Ok(p) => p,
        Err(m) => return refuse(m),
    };
    if plan.worktrees.is_empty() && !plan.stale && plan.branches.is_empty() {
        return ok("nothing to clean up", None);
    }

    // --- the backup, checked before anything is removed. Decide where it goes before creating anything,
    // so a refused path leaves no folder behind.
    let dir_canon = match resolve_planned(backup_dir) {
        Ok(d) => d,
        Err(e) => return refuse(format!("choose another backup folder: {e}")),
    };
    // Windows and macOS file systems are normally case-insensitive: "c:/repo/backups" is "C:/Repo/Backups". Comparing in lower case there can
    // only refuse more (a case-sensitive volume), never less.
    let fold = |p: &str| if cfg!(any(windows, target_os = "macos")) { p.to_lowercase() } else { p.to_string() };
    let dir_cmp = fold(&dir_canon);
    let inside = |root: &str| {
        let r = fold(&resolve_planned(root).unwrap_or_else(|_| canon(root)));
        dir_cmp == r || dir_cmp.starts_with(&format!("{}/", r.trim_end_matches('/')))
    };
    // git accepts a subdirectory as the repository, so the roots that matter are the ones git resolves: the checkout's top level and the
    // main worktree, not whatever string the caller passed.
    let toplevel = match git_mut(repo, &["rev-parse", "--show-toplevel"]) {
        Ok(t) => t.trim().to_string(),
        Err(_) => String::new(), // a bare repository has none; the main worktree list below still applies
    };
    let main_wt: Vec<String> = snap.worktrees.iter().filter(|w| w.is_main).map(|w| w.path.clone()).collect();
    if inside(repo) || (!toplevel.is_empty() && inside(&toplevel)) || main_wt.iter().any(|p| inside(p)) || plan.worktrees.iter().any(|w| inside(&w.path)) || plan.stale_paths.iter().any(|p| inside(p)) {
        return refuse("the backup folder must be outside the repository and its worktrees, which are about to be cleaned");
    }
    if let Err(e) = std::fs::create_dir_all(backup_dir) {
        return refuse(format!("cannot create the backup folder: {e}"));
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let safe_name = safe_component(&snap.name);
    // the repository's own path is part of the name, so two repositories with the same folder name never share a backup
    let tag = format!("{safe_name}-{:08x}-{stamp}", fnv1a(&canon(repo)));
    let base = dir_canon.trim_end_matches('/').to_string();
    let bundle = format!("{base}/{tag}.bundle");
    // The bundle is written inside a private folder created here (exclusively: an existing name, a symlink included, fails), then
    // published under its final name without overwriting anything. Everything that gates deletion is checked on the FINAL file.
    let private = format!("{base}/.{tag}.partial");
    if let Err(e) = create_private_dir(&private) {
        return refuse(format!("cannot create a private folder for the backup ({e}); nothing was deleted"));
    }
    let staged = format!("{private}/backup.bundle");
    // Every local branch tip as it is right before the bundle is made, the protected ones (default, checked out in the main checkout)
    // included: the backup promises all of them, so all of them are compared with it below.
    let all_tips: Vec<(String, String)> = match git_mut(repo, &["for-each-ref", "--format=%(objectname) %(refname)", "refs/heads"]) {
        Ok(o) => o.lines().filter_map(|l| l.split_once(' ')).map(|(t, r)| (r.to_string(), t.to_string())).collect(),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&private);
            return refuse(format!("could not list the local branches, nothing was deleted: {e}"));
        }
    };
    let published = git_mut(repo, &["bundle", "create", &staged, "--branches"])
        .map_err(|e| format!("backup failed: {e}"))
        .and_then(|_| git_mut(repo, &["bundle", "verify", &staged]).map(|_| ()).map_err(|e| format!("the backup did not verify: {e}")))
        .and_then(|_| publish_new(&staged, &bundle).map_err(|e| format!("cannot publish the backup as {bundle} (nothing is overwritten): {e}")));
    let _ = std::fs::remove_dir_all(&private);
    if let Err(m) = published {
        return refuse(format!("{m}; nothing was deleted"));
    }
    if !std::fs::symlink_metadata(&bundle).map(|m| m.is_file()).unwrap_or(false) {
        return refuse("the backup is not a regular file, nothing was deleted");
    }
    if let Err(e) = git_mut(repo, &["bundle", "verify", &bundle]) {
        return refuse(format!("the backup did not verify, nothing was deleted: {e}"));
    }
    let heads = match git_mut(repo, &["bundle", "list-heads", &bundle]) {
        Ok(h) => h,
        Err(e) => return refuse(format!("could not read the backup back, nothing was deleted: {e}")),
    };
    for (name, tip) in &plan.branches {
        let want = format!("{tip} refs/heads/{name}");
        if !heads.lines().any(|l| l.trim() == want) {
            return refuse(format!("the backup does not contain {name} at {tip}, nothing was deleted"));
        }
    }
    for (full_ref, tip) in &all_tips {
        if !heads.lines().any(|l| l.trim() == format!("{tip} {full_ref}")) {
            return refuse(format!("the backup does not contain {full_ref} at {tip} (it may have moved while the backup was made), nothing was deleted"));
        }
    }
    // The backup is on stable storage before anything is removed, not only in the page cache.
    if let Err(e) = sync_path(&bundle) {
        return refuse(format!("could not flush the backup to disk, nothing was deleted: {e}"));
    }
    // A worktree's HEAD was only checked against the branches as they were when planning; a branch can move before the bundle was made.
    // Every HEAD that is about to lose its worktree (or its record) must be inside the bundle that was just verified.
    let tips: Vec<&str> = heads.lines().filter_map(|l| l.split_whitespace().next()).collect();
    for (name, head) in plan.worktrees.iter().map(|w| (w.name.as_str(), w.head.as_str())).chain(plan.stale_paths.iter().map(String::as_str).zip(plan.stale_heads.iter().map(String::as_str))) {
        let held = tips.iter().any(|t| git_mut(repo, &["merge-base", "--is-ancestor", head, t]).is_ok());
        if !held {
            return refuse(format!("the backup does not hold the commit {head} that {name} is at (a branch moved while it was made), nothing was deleted"));
        }
    }
    // The exact tracked diff of every worktree is read once here, written out where there is one, and compared again
    // right before the worktree is removed.
    let mut patches: Vec<String> = Vec::new();
    let mut patch_of: Vec<Option<String>> = Vec::new();
    let mut saved: Vec<Vec<u8>> = Vec::new();
    for (i, w) in plan.worktrees.iter().enumerate() {
        let diff = match run_unfiltered(&w.path, &DIFF_ARGS, Duration::from_secs(120)) {
            Ok(d) => d,
            Err(e) => return refuse(format!("could not read the changes in {}, nothing was deleted: {e}", w.name)),
        };
        if !diff.is_empty() {
            // the index keeps two worktrees whose folders share a name from overwriting each other's patch
            let patch = format!("{base}/{tag}-{}-{}.patch", i + 1, safe_component(&w.name));
            if let Err(e) = write_new(&patch, &diff).and_then(|_| sync_path(&patch)) {
                return refuse(format!("could not write {patch} (it may already exist; nothing is overwritten), nothing was deleted: {e}"));
            }
            if std::fs::metadata(&patch).map(|m| m.len()).ok() != Some(diff.len() as u64) {
                return refuse(format!("the saved changes for {} are incomplete, nothing was deleted", w.name));
            }
            patch_of.push(Some(patch.clone()));
            patches.push(patch);
        } else {
            patch_of.push(None);
        }
        saved.push(diff);
    }

    // --- now clean up; the backup exists and was verified. GitHub is asked once more before anything is removed: if the repository stopped
    // being archived while the backup was made, nothing is removed and the backup stays as a copy.
    match lookup(repo) {
        Ok(i) if i.archived => {
            // the default may have changed since planning to a branch whose worktree is about to be removed
            if let Some(d) = i.default_branch.as_deref() {
                if plan.worktrees.iter().any(|w| w.branch.as_deref() == Some(d)) {
                    return refuse(format!("GitHub's default branch is now {d}, which has a worktree that was about to be removed, so nothing was removed; the backup is kept at {bundle}"));
                }
            }
        }
        Ok(_) => return refuse(format!("GitHub no longer reports the repository as archived, so nothing was removed; the backup is kept at {bundle}")),
        Err(e) => return refuse(format!("could not re-check GitHub before removing anything ({e}), so nothing was removed; the backup is kept at {bundle}")),
    }
    let mut notes: Vec<String> = Vec::new();
    let (mut removed_wt, mut deleted_br) = (0usize, 0usize);
    for ((w, diff), patch) in plan.worktrees.iter().zip(&saved).zip(&patch_of) {
        // The saved patch is what lets --force be used at all, so it must still be intact on disk, not just in memory.
        if let Some(path) = patch {
            if let Err(m) = verify_patch(path, diff) {
                notes.push(format!("kept worktree {}: {m}", w.name));
                continue;
            }
        }
        // Time has passed (the bundle, the patches). Remove a worktree only if it is still exactly what was backed up.
        if let Err(m) = recheck_worktree(repo, w, diff, ack_no_process_check) {
            notes.push(format!("kept worktree {}: {m}", w.name));
            continue;
        }
        let mut args = vec!["worktree", "remove"];
        if !diff.is_empty() {
            args.push("--force"); // only because the edits are saved in a patch that was just re-verified
        }
        args.extend(["--", &w.path]);
        // the last look for a running program comes immediately before the removal, not before the HEAD and diff reads that precede it
        if let Err(m) = process_guard_with(&w.path, ack_no_process_check, true) {
            notes.push(format!("kept worktree {}: {m}", w.name));
            continue;
        }
        let cfg = match git::filter_config(repo) {
            Ok(c) => c,
            Err(e) => {
                notes.push(format!("could not remove worktree {}: {e}", w.name));
                continue;
            }
        };
        // and the folder is looked at once more, last before the removal: the scans above take time, and a removal must never act
        // through a link
        if let Err(m) = not_a_link(&w.path) {
            notes.push(format!("kept worktree {}: {m}", w.name));
            continue;
        }
        match git::run_mut_cfg(repo, &args, Duration::from_secs(60), &cfg) {
            Ok(_) => removed_wt += 1,
            Err(e) => notes.push(format!("could not remove worktree {}: {e}", w.name)),
        }
    }
    let mut stale_summary = None;
    if plan.stale {
        let planned: Vec<(String, String)> = plan.stale_paths.iter().cloned().zip(plan.stale_heads.iter().cloned()).collect();
        let outcome = match remove_planned_stale_records(repo, &planned) {
            Ok((n, gone, more)) => {
                notes.extend(more);
                Ok((n, gone))
            }
            Err(e) => {
                notes.push(format!("did not remove the stale worktree records: {e}"));
                Err(e)
            }
        };
        stale_summary = Some(stale_records_summary(planned.len(), &outcome));
    }
    // The default can change while we work (origin/HEAD moved): it is read again right before EACH deletion, must be a real local branch
    // (a stale origin/HEAD names one that is not, which would protect nothing), and what it names is never deleted.
    let current_default = || -> Result<String, String> {
        let d = git::default_branch_name(repo)?;
        git_mut(repo, &["rev-parse", "--verify", "-q", &format!("refs/heads/{d}")]).map_err(|_| format!("`{d}` is not a local branch"))?;
        Ok(d)
    };
    for (name, tip) in &plan.branches {
        // GitHub's default can change while the backup is made: asked again right before this deletion, and the repository must still be
        // archived. Any failure or surprise keeps the branch.
        let gh_now = match lookup(repo) {
            Ok(i) if i.archived => i,
            Ok(_) => {
                notes.push(format!("kept {name}: GitHub no longer reports the repository as archived"));
                continue;
            }
            Err(e) => {
                notes.push(format!("kept {name}: could not re-check GitHub ({e})"));
                continue;
            }
        };
        if [gh_now.default_branch.as_deref(), github_default.as_deref()].contains(&Some(name.as_str())) {
            notes.push(format!("kept {name}: GitHub's default branch"));
            continue;
        }
        match current_default() {
            Ok(d) if &d != name => {}
            Ok(_) => {
                notes.push(format!("kept {name}: it is the default branch now"));
                continue;
            }
            Err(e) => {
                notes.push(format!("kept {name}: could not re-check the default branch ({e})"));
                continue;
            }
        }
        match delete_branch_at(repo, name, tip) {
            Ok(()) => deleted_br += 1,
            Err(m) if m.starts_with("DELETED:") => notes.push(format!("{name} {m}")),
            Err(m) => notes.push(format!("kept {name}: {m}")),
        }
    }

    let mut message = format!(
        "removed {removed_wt} worktree(s) and deleted {deleted_br} local branch(es) of an archived repository. Backup: {bundle}"
    );
    if !patches.is_empty() {
        message.push_str(&format!(". Uncommitted changes saved as: {}", patches.join(", ")));
    }
    if let Some(s) = stale_summary {
        message.push_str(&format!(". {s}"));
    }
    if !notes.is_empty() {
        message.push_str(&format!(". Not everything went through: {}", notes.join("; ")));
    }
    // on Windows a path with `$`, `%`, a backtick or a double quote has no command that is right in both shells: then say how to restore by hand
    let undo = undo_command(&[Word::Lit("git"), Word::Lit("-C"), Word::Val(repo), Word::Lit("fetch"), Word::Val(&bundle), Word::Val("refs/heads/*:refs/heads/restored/*")]);
    if undo.is_none() {
        message.push_str(&format!(
            ". No undo command can be written safely for this shell; to restore the branches, run git fetch with the backup bundle above inside {repo}, using the refspec refs/heads/*:refs/heads/restored/*"
        ));
    }
    ActionResult { ok: notes.is_empty(), message, undo }
}

/// The part of the result message about missing worktree records: `planned` were planned, and `outcome` is how many were removed and how
/// many git had already removed by itself, or why the removal did not run. It claims only what happened; the reasons for any record left
/// are in the notes.
#[cfg(feature = "archive-cleanup")]
fn stale_records_summary(planned: usize, outcome: &Result<(usize, usize), String>) -> String {
    const ONLY_BOOKKEEPING: &str = "that removes only git's bookkeeping, never a folder, so if one was on a drive that was merely unmounted its files are still there (`git worktree repair` can relink them)";
    let (n, gone) = match outcome {
        Ok(x) => *x,
        Err(_) => return format!("The {planned} missing worktree record(s) were not removed (see what did not go through)"),
    };
    let total = planned.saturating_sub(gone);
    let already = if gone > 0 { format!(" ({gone} had already been removed by git itself)") } else { String::new() };
    match n {
        _ if total == 0 => format!("The {planned} missing worktree record(s) had already been removed by git itself"),
        _ if n >= total => format!("Removed {n} missing worktree record(s){already}; {ONLY_BOOKKEEPING}"),
        0 => format!("None of the {total} missing worktree record(s) was removed{already} (see what did not go through)"),
        _ => format!("Removed {n} of {total} missing worktree record(s), the rest were kept{already} (see what did not go through); {ONLY_BOOKKEEPING}"),
    }
}

/// Create `path` exclusively and write `bytes` to it. It never overwrites and never follows a symlink, a dangling one included.
#[cfg(feature = "archive-cleanup")]
fn write_new(path: &str, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600); // a backup can hold source and uncommitted secrets: owner only
    let mut f = o.open(path)?;
    f.write_all(bytes)?;
    f.sync_all() // on stable storage before a worktree is removed on the strength of it
}

/// Flush a finished file (and, on Unix, its folder entry) to stable storage.
#[cfg(feature = "archive-cleanup")]
fn sync_path(path: &str) -> std::io::Result<()> {
    std::fs::OpenOptions::new().write(true).open(path)?.sync_all()?;
    #[cfg(unix)]
    if let Some(dir) = Path::new(path).parent() {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// Create the staging folder exclusively, readable by its owner only (on Unix; Windows folders inherit their parent's access list).
#[cfg(feature = "archive-cleanup")]
fn create_private_dir(path: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut b = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.create(path)
    }
    #[cfg(not(unix))]
    std::fs::create_dir(path)
}

/// Owner-only access for a finished backup file, whatever mode the tool that wrote it used.
#[cfg(feature = "archive-cleanup")]
fn make_private(path: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Does the tree at `rev` contain a gitlink (mode 160000, a submodule)? A bundle holds the superproject only, so the commits behind a
/// gitlink are not in it. Fails closed: if git cannot say, that is an error, not "no".
#[cfg(feature = "archive-cleanup")]
fn has_gitlinks(repo: &str, rev: &str) -> Result<bool, String> {
    // Lists every file's mode, so it gets a longer limit than the usual 60 s: a large tree must not make the whole cleanup refuse.
    let out = git::run_bytes(repo, &["ls-tree", "-r", "--format=%(objectmode)", rev], Duration::from_secs(600))
        .map_err(|e| format!("could not inspect {rev} for submodules ({e})"))?;
    Ok(out.split(|b| *b == b'\n').any(|l| l.trim_ascii() == b"160000"))
}

/// Write `bytes` to `path` and check what is on disk, byte for byte, and that it is a regular file rather than a link.
#[cfg(feature = "archive-cleanup")]
fn verify_patch(path: &str, bytes: &[u8]) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => {}
        _ => return Err("the saved patch is no longer a regular file".into()),
    }
    match std::fs::read(path) {
        Ok(on_disk) if on_disk == bytes => Ok(()),
        Ok(_) => Err("the saved patch changed after it was written".into()),
        Err(e) => Err(format!("could not read the saved patch back ({e})")),
    }
}

/// Move a finished file to `dst` without ever replacing something that is already there (a symlink included): a hard link fails if the
/// name exists, and where the filesystem has no hard links the bytes are copied into an exclusively created file instead.
#[cfg(feature = "archive-cleanup")]
fn publish_new(src: &str, dst: &str) -> std::io::Result<()> {
    match std::fs::hard_link(src, dst) {
        Ok(()) => make_private(dst),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
        Err(_) => write_new(dst, &std::fs::read(src)?),
    }
}

/// Delete a local branch only if it is still exactly at the backed-up commit, and no worktree has it checked out. The ref is removed
/// with `update-ref -d <ref> <old value>`, which git applies atomically: if anything moved the branch in between, it does nothing.
#[cfg(feature = "archive-cleanup")]
fn delete_branch_at(repo: &str, name: &str, tip: &str) -> Result<(), String> {
    let full_ref = format!("refs/heads/{name}");
    let now = git_mut(repo, &["rev-parse", "--verify", &full_ref]).map_err(|_| "it no longer exists".to_string())?;
    let now = now.trim();
    if now != tip {
        return Err("it moved since the backup".into());
    }
    let held = git_mut(repo, &["for-each-ref", "--format=%(worktreepath)", &full_ref]).unwrap_or_else(|_| "?".into());
    if !held.trim().is_empty() {
        return Err("it is checked out in a worktree".into());
    }
    git_mut(repo, &["update-ref", "-d", &full_ref, now]).map_err(|e| format!("could not delete it: {e}"))?;
    // git allows deleting a checked-out ref, and a worktree could have been created on the branch after the check above. Looked at again
    // now that the ref is gone: if one holds it, the branch goes back exactly as it was (create-only, so nothing is overwritten).
    if checked_out_anywhere(repo, &full_ref) {
        return Err(match git_mut(repo, &["update-ref", &full_ref, now, ""]) {
            Ok(_) => "a worktree started using it during the cleanup, so it was put back".to_string(),
            Err(e) => format!(
                "DELETED: a worktree started using it during the cleanup and it could NOT be put back ({e}). Restore it with: git -C <repo> update-ref {full_ref} {now}"
            ),
        });
    }
    // what `git branch -D` also does; the branch's own settings go with it
    let _ = git_mut(repo, &["config", "--remove-section", &format!("branch.{name}")]);
    Ok(())
}

/// Does any worktree's HEAD name this branch? Read from the worktree list, so it still works after the ref itself is deleted.
#[cfg(feature = "archive-cleanup")]
fn checked_out_anywhere(repo: &str, full_ref: &str) -> bool {
    match git_mut(repo, &["worktree", "list", "--porcelain"]) {
        Ok(out) => out.lines().any(|l| l.trim() == format!("branch {full_ref}")),
        Err(_) => true, // cannot tell: assume it is, so the branch is put back
    }
}

/// The tracked changes of a worktree as a restorable patch. A repository's own config may name an external diff program or textconv
/// filter; both are switched off, because their output is not something `git apply` can restore.
#[cfg(feature = "archive-cleanup")]
const DIFF_ARGS: [&str; 6] = ["diff", "HEAD", "--binary", "--no-ext-diff", "--no-textconv", "--no-color"];

/// Every configuration key that is set, from all levels. `--list` succeeds with or without matches, so a non-zero exit is a real failure
/// (unlike `--get-regexp`, which also exits non-zero for "no match").
#[cfg(feature = "archive-cleanup")]
fn config_keys(repo: &str) -> Result<Vec<String>, String> {
    git::config_names(repo)
}

/// A shallow or partial repository cannot make a self-contained bundle: it would list boundary commits as prerequisites, which
/// `git bundle verify` finds locally, but a fresh repository cannot.
#[cfg(feature = "archive-cleanup")]
fn incomplete_history(repo: &str, keys: &[String]) -> Result<Option<&'static str>, String> {
    if git_mut(repo, &["rev-parse", "--is-shallow-repository"]).map_err(|e| format!("could not tell whether the repository is shallow ({e})"))?.trim() == "true" {
        return Ok(Some("a shallow clone"));
    }
    let partial = keys.iter().any(|k| k == "extensions.partialclone" || (k.starts_with("remote.") && (k.ends_with(".promisor") || k.ends_with(".partialclonefilter"))));
    Ok(if partial { Some("a partial clone") } else { None })
}

/// Does a configured filter (Git LFS, for one) actually apply to a tracked file of this worktree? With filters switched off the working
/// file is compared to the stored blob unconverted, so such a file would look modified and a patch of it would not be what a normal
/// checkout holds. Git itself answers through `check-attr`, which sees nested, global, multi-valued and per-worktree attributes alike.
/// Only runs when some filter is configured at all, which most repositories have none of. Returns the first filter name found.
#[cfg(feature = "archive-cleanup")]
fn filter_in_use(path: &str) -> Result<Option<String>, String> {
    let names = git::filter_names(path)?;
    if names.is_empty() {
        return Ok(None);
    }
    let files = git::run_bytes(path, &["ls-files", "-z"], Duration::from_secs(60)).map_err(|e| format!("could not list the tracked files ({e})"))?;
    let paths: Vec<&[u8]> = files.split(|b| *b == 0).filter(|p| !p.is_empty()).collect();
    for chunk in paths.chunks(100) {
        // a name that is not valid UTF-8 cannot be handed to git unchanged through an argument, and a lossy copy would name another file
        let strs: Vec<String> = chunk
            .iter()
            .map(|p| String::from_utf8(p.to_vec()).map_err(|_| "a tracked file name is not valid UTF-8, so its attributes cannot be checked reliably".to_string()))
            .collect::<Result<_, _>>()?;
        let mut args: Vec<&str> = vec!["check-attr", "-z", "filter", "--"];
        args.extend(strs.iter().map(String::as_str));
        let out = git::run_bytes(path, &args, Duration::from_secs(60)).map_err(|e| format!("could not read the attributes ({e})"))?;
        // path NUL attribute NUL value NUL, repeated
        let fields: Vec<&[u8]> = out.split(|b| *b == 0).collect();
        for triple in fields.chunks(3) {
            if let [_, _, value] = triple {
                let v = String::from_utf8_lossy(value);
                if names.contains(v.as_ref()) {
                    return Ok(Some(v.into_owned()));
                }
            }
        }
    }
    Ok(None)
}

/// `git::run_bytes` with every filter switched off (see `git::filter_config`).
#[cfg(feature = "archive-cleanup")]
fn run_unfiltered(dir: &str, args: &[&str], timeout: Duration) -> Result<Vec<u8>, String> {
    git::run_bytes_cfg(dir, args, timeout, &git::filter_config(dir)?)
}

/// Remove exactly the stale worktree records that were planned, and nothing else. `git worktree prune` is repository-wide, so a record
/// that became stale after planning (never checked against the bundle) could be dropped with it, and no check can be atomic with it. What
/// prune does for one record is delete its folder under `<git dir>/worktrees/`, so that is done here for the planned records only, each
/// after re-checking that the folder is still gone, the record is not locked, and its HEAD is still the commit that was planned.
/// A record's `gitdir` may hold a relative path (`worktree.useRelativePaths`); it is resolved against the record's own folder, as git does.
/// Returns how many were removed, how many were already gone (git itself no longer lists them, e.g. an auto-gc pruned them meanwhile),
/// and a note for each planned record left alone, including one that could not be found or matched, or that matched more than one record.
#[cfg(feature = "archive-cleanup")]
fn remove_planned_stale_records(repo: &str, planned: &[(String, String)]) -> Result<(usize, usize, Vec<String>), String> {
    let common = git_mut(repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).map_err(|e| format!("could not find the git directory ({e})"))?;
    let admin_root = Path::new(common.trim()).join("worktrees");
    // The folder is gone, so only its parent can be resolved; that settles /var vs /private/var and 8.3 short names, which git's own
    // record and the worktree list may spell differently.
    let key = |p: &str| {
        let path = Path::new(p);
        let t = match (path.parent().and_then(|d| std::fs::canonicalize(d).ok()), path.file_name()) {
            (Some(d), Some(n)) => canon(&d.join(n).to_string_lossy()),
            _ => canon(p),
        };
        if cfg!(windows) { t.to_lowercase() } else { t }
    };
    let (mut removed, mut already_gone, mut notes) = (0usize, 0usize, Vec::new());
    let entries = match std::fs::read_dir(&admin_root) {
        Ok(e) => Some(e),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None, // no records at all
        Err(e) => return Err(format!("could not list the worktree records ({e})")),
    };
    // Every record that names a planned path, found before anything is removed, so a path two records claim is never decided by the order
    // the folder happens to be listed in. A record whose own path cannot be read or resolved could be any of them.
    let mut found: Vec<Vec<std::path::PathBuf>> = vec![Vec::new(); planned.len()];
    let mut unreadable = 0usize;
    for entry in entries.into_iter().flatten() {
        let Ok(entry) = entry else {
            unreadable += 1;
            continue;
        };
        let dir = entry.path();
        // the record's own pointer back to its worktree: "<worktree>/.git"
        let Some(wt) = std::fs::read_to_string(dir.join("gitdir")).ok().and_then(|g| record_worktree_path(&dir, &g)) else {
            unreadable += 1;
            continue;
        };
        if let Some(i) = planned.iter().position(|(p, _)| key(p) == key(&wt)) {
            found[i].push(dir);
        }
    }
    // What git itself still lists, to tell a record that is already gone from one this code could not match.
    let listed: Option<Vec<String>> = git_mut(repo, &["worktree", "list", "--porcelain"])
        .ok()
        .map(|o| o.lines().filter_map(|l| l.strip_prefix("worktree ")).map(&key).collect());
    for ((path, head), dirs) in planned.iter().zip(found) {
        let dir = match dirs.as_slice() {
            [d] => d,
            [] => {
                match &listed {
                    Some(l) if unreadable == 0 && !l.contains(&key(path)) => already_gone += 1,
                    _ => notes.push(format!(
                        "no worktree record could be matched to {path} (a gitdir file is unreadable or names a path that cannot be resolved), so nothing was removed for it; check `git worktree list`"
                    )),
                }
                continue;
            }
            _ => {
                notes.push(format!("more than one worktree record points at {path}, so all of them were kept"));
                continue;
            }
        };
        if Path::new(path).exists() {
            notes.push(format!("{path} exists again, so its record was kept"));
            continue;
        }
        if dir.join("locked").exists() {
            notes.push(format!("{path} was locked after planning, so its record was kept"));
            continue;
        }
        // its HEAD is a commit id (detached) or a branch name; either way it must still be the planned commit
        let raw = std::fs::read_to_string(dir.join("HEAD")).unwrap_or_default();
        let raw = raw.trim();
        let now = match raw.strip_prefix("ref: ") {
            Some(r) => git_mut(repo, &["rev-parse", "--verify", r]).map(|h| h.trim().to_string()).unwrap_or_default(),
            None => raw.to_string(),
        };
        if now != *head {
            notes.push(format!("the record for {path} points at another commit than the one planned, so it was kept"));
            continue;
        }
        match std::fs::remove_dir_all(dir) {
            Ok(()) => removed += 1,
            Err(e) => notes.push(format!("could not remove the record for {path}: {e}")),
        }
    }
    Ok((removed, already_gone, notes))
}

/// The worktree folder a record's `gitdir` file names ("<worktree>/.git"). git writes an absolute path, or with
/// `worktree.useRelativePaths` one relative to the record's own folder (`admin_dir`). A relative path is joined to that folder and its
/// `.`/`..` parts folded away lexically, as git does. None when it cannot be resolved safely (empty, rooted without a drive on Windows,
/// or `..` climbing above the root), so that record is never matched.
#[cfg(feature = "archive-cleanup")]
fn record_worktree_path(admin_dir: &Path, gitdir: &str) -> Option<String> {
    use std::path::Component;
    let wt = gitdir.trim().trim_end_matches(".git").trim_end_matches(['/', '\\']);
    if wt.is_empty() {
        return None;
    }
    let p = Path::new(wt);
    if p.is_absolute() {
        return Some(wt.to_string());
    }
    if p.has_root() || p.components().any(|c| matches!(c, Component::Prefix(_))) {
        return None; // "/x" or "C:x" on Windows: relative to a drive or folder that is not known here
    }
    let mut out = std::path::PathBuf::new();
    for c in admin_dir.join(p).components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(out.components().next_back(), Some(Component::Normal(_))) || !out.pop() {
                    return None;
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    Some(out.to_string_lossy().into_owned())
}

/// Has a gitlink (mode 160000, a submodule) ever been in the history of any of `revs`? A submodule's commits are not in a bundle, so an
/// old commit that had one cannot be fully checked out from the backup. Every change in every commit is listed (merges against each
/// parent, the root commit too, renames not detected) and the old and new modes are looked at, whether or not a `.gitmodules` exists.
#[cfg(feature = "archive-cleanup")]
fn history_has_submodules(repo: &str, revs: &[String]) -> Result<bool, String> {
    if revs.is_empty() {
        return Ok(false);
    }
    let mut args = vec!["log", "--raw", "--no-color", "--no-abbrev", "--no-renames", "-m", "--root", "--format="];
    args.extend(revs.iter().map(String::as_str));
    args.push("--");
    let out = git::run_bytes(repo, &args, Duration::from_secs(600)).map_err(|e| format!("could not inspect the history for submodules ({e})"))?;
    // ":<old mode> <new mode> <old id> <new id> <status>\t<path>"
    Ok(out.split(|b| *b == b'\n').any(|l| {
        let l = l.trim_ascii();
        l.first() == Some(&b':') && {
            let mut f = l[1..].split(|b| *b == b' ');
            f.next() == Some(b"160000") || f.next() == Some(b"160000")
        }
    }))
}

/// FNV-1a, only to tell backup files of different repositories apart; not a security measure.
#[cfg(feature = "archive-cleanup")]
fn fnv1a(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16_777_619);
    }
    h
}

#[cfg(feature = "archive-cleanup")]
fn safe_component(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// Where `p` will really be once it exists: the deepest existing ancestor is resolved (symlinks, `\\?\`, case), the rest appended.
/// Nothing is created, so a path that is then refused leaves nothing behind. Entries are looked at without following links, so a
/// symlink that leads nowhere is an error here instead of being mistaken for a missing folder that `create_dir_all` would then follow.
#[cfg(feature = "archive-cleanup")]
fn resolve_planned(p: &str) -> Result<String, String> {
    let abs = std::path::absolute(p).unwrap_or_else(|_| std::path::PathBuf::from(p));
    let mut rest: Vec<String> = Vec::new();
    let mut cur = abs.clone();
    while std::fs::symlink_metadata(&cur).is_err() {
        match (cur.file_name(), cur.parent()) {
            (Some(n), Some(par)) => {
                rest.push(n.to_string_lossy().into_owned());
                cur = par.to_path_buf();
            }
            _ => break,
        }
    }
    let mut out = match std::fs::canonicalize(&cur) {
        Ok(c) => canon(&c.to_string_lossy()),
        Err(e) => return Err(format!("{} cannot be resolved (a symlink that leads nowhere?): {e}", cur.display())),
    };
    for c in rest.iter().rev() {
        if !out.ends_with('/') {
            out.push('/');
        }
        out.push_str(c);
    }
    Ok(out)
}

/// What would make removing this worktree lose something a branch backup cannot hold, checked fresh from the disk.
#[cfg(feature = "archive-cleanup")]
fn fresh_problems(path: &str, ack_no_process_check: bool) -> Vec<String> {
    let mut v = Vec::new();
    match run_unfiltered(path, &["status", "--porcelain=v1", "-z", "--untracked-files=all"], Duration::from_secs(60)) {
        Ok(out) => {
            let (mut untracked, mut conflicted) = (0, 0);
            let mut entries = out.split(|b| *b == 0);
            while let Some(e) = entries.next() {
                if e.len() < 3 {
                    continue;
                }
                let (x, y) = (e[0], e[1]);
                match (x, y) {
                    (b'?', b'?') => untracked += 1,
                    (b'A', b'A') | (b'D', b'D') => conflicted += 1,
                    _ if x == b'U' || y == b'U' => conflicted += 1,
                    _ => {}
                }
                // a rename or copy is followed by its original path, which is a path and not a status
                if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
                    entries.next();
                }
            }
            if untracked > 0 {
                v.push(format!("{untracked} untracked file(s) that a backup of commits cannot hold; copy or remove them yourself first"));
            }
            if conflicted > 0 {
                v.push("unresolved merge conflicts".to_string());
            }
        }
        Err(e) => v.push(format!("could not inspect the worktree ({e})")),
    }
    match git::run_bytes(path, &["ls-files", "--stage", "-z"], Duration::from_secs(60)) {
        Ok(out) => {
            if out.split(|b| *b == 0).any(|e| e.starts_with(b"160000 ")) {
                v.push("a submodule in the index, whose commits and edits a branch backup cannot hold".to_string());
            }
        }
        Err(e) => v.push(format!("could not inspect the index ({e})")),
    }
    match filter_in_use(path) {
        Ok(None) => {}
        Ok(Some(name)) => v.push(format!(
            "tracked files use the `{name}` filter (Git LFS, for one); a patch and bundle cannot hold what it stores elsewhere, and its configured program is never run here"
        )),
        Err(e) => v.push(e),
    }
    // `git status` and `git diff` do not report edits to a file marked assume-unchanged or skip-worktree (a sparse checkout uses the latter),
    // so an empty diff would not mean "nothing to save".
    match git::run_bytes(path, &["ls-files", "-v", "-z"], Duration::from_secs(60)) {
        Ok(out) => {
            if out.split(|b| *b == 0).any(|e| e.len() > 2 && (e[0].is_ascii_lowercase() || e[0] == b'S')) {
                v.push("files marked assume-unchanged or skip-worktree (a sparse checkout too), whose edits git does not report; clear that flag first".to_string());
            }
        }
        Err(e) => v.push(format!("could not inspect the index flags ({e})")),
    }
    let ignored = git::ignored_files_with(path, true);
    if !ignored.is_empty() {
        v.push(format!("ignored files that removal would delete: {}; copy or remove them yourself first", ignored.join(", ")));
    }
    if let Err(m) = process_guard_with(path, ack_no_process_check, true) {
        v.push(m);
    }
    v
}

/// The worktree folder itself (its last path component, looked at without following it) must not be a symlink or junction: a forced
/// `git worktree remove` and the status, diff and ignored-file scans would otherwise act on whatever the link points to.
#[cfg(feature = "archive-cleanup")]
fn not_a_link(path: &str) -> Result<(), String> {
    not_a_link_by(path, &git::link_status)
}

/// `not_a_link` with the lstat probe passed in. Fails closed: a folder that cannot be looked at (other than "not there", which the
/// callers handle as a missing worktree) is refused, never taken for a plain folder.
#[cfg(feature = "archive-cleanup")]
fn not_a_link_by(path: &str, probe: &dyn Fn(&Path) -> std::io::Result<bool>) -> Result<(), String> {
    // `lstat("link/")` follows the link, so the check must see the name without trailing separators
    let trimmed = path.trim_end_matches(['/', '\\']);
    let p = if trimmed.is_empty() || trimmed.ends_with(':') { path } else { trimmed };
    match probe(Path::new(p)) {
        Ok(false) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(true) => Err(format!("its folder {path} is a symlink or junction, which removal and the backup scans would act through; replace it with the real folder or remove the link yourself")),
        Err(e) => Err(format!("could not check whether its folder {path} is a symlink or junction ({e})")),
    }
}

/// The worktree must still be exactly what was backed up: same checks as the plan, same HEAD, same tracked diff byte for byte.
#[cfg(feature = "archive-cleanup")]
fn recheck_worktree(repo: &str, w: &git::Worktree, saved_diff: &[u8], ack_no_process_check: bool) -> Result<(), String> {
    not_a_link(&w.path)?;
    // The record at this path must still be the one that was planned: another worktree created there meanwhile (same commit, other
    // branch) passes every check below, yet was never backed up as itself.
    match git::worktree_identity(repo, &w.path) {
        Ok(Some(id)) => {
            if id.branch != w.branch || id.detached != w.detached {
                return Err("the worktree at this path is no longer the one that was planned (another branch or detached HEAD)".into());
            }
            if id.locked || id.prunable {
                return Err("the worktree was locked or marked prunable after planning".into());
            }
        }
        Ok(None) => return Err("git no longer lists a worktree at this path".into()),
        Err(e) => return Err(format!("could not re-read the worktree list ({e})")),
    }
    let problems = fresh_problems(&w.path, ack_no_process_check);
    if !problems.is_empty() {
        return Err(problems.join("; "));
    }
    let head = git_mut(&w.path, &["rev-parse", "HEAD"]).map_err(|e| format!("could not read HEAD again ({e})"))?;
    let head = head.trim();
    if head != w.head {
        return Err("its HEAD moved after the backup".into());
    }
    let now = run_unfiltered(&w.path, &DIFF_ARGS, Duration::from_secs(120)).map_err(|e| format!("could not read its changes again ({e})"))?;
    if now != saved_diff {
        return Err("its tracked changes differ from the saved patch (edited after the backup)".into());
    }
    Ok(())
}

/// Does this path exist? Only a confirmed "not found" counts as gone; any other failure (permission, I/O) is an error, because a folder
/// that cannot be inspected must never be treated as a missing one whose record may be pruned.
fn exists_strict(path: &str) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("cannot inspect {path} ({e})")),
    }
}

/// Everything that could make `archived_backup_cleanup` unsafe, collected so the whole operation is refused before anything changes.
#[cfg(feature = "archive-cleanup")]
fn archive_plan(repo: &str, snap: &git::Snapshot, github_default: Option<&str>, ack_no_process_check: bool) -> Result<ArchivePlan, String> {
    let mut problems: Vec<String> = Vec::new();
    let mut worktrees = Vec::new();
    let mut stale = false;
    let mut stale_paths: Vec<String> = Vec::new();
    let mut stale_heads: Vec<String> = Vec::new();
    for w in snap.worktrees.iter().filter(|w| !w.is_main) {
        if let Some(reason) = &w.locked {
            problems.push(format!("{} is locked ({reason}); unlock it with git first", w.name));
            continue;
        }
        // The default branch is never touched, and neither is a worktree that has it checked out (the main checkout may be on another branch).
        if let Some(b) = w.branch.as_deref() {
            let local_default = snap.branches.iter().any(|x| x.is_default && x.name == b);
            if local_default || github_default == Some(b) {
                continue;
            }
        }
        // The full HEAD is captured once, first, and every check below (containment, gitlinks) and the later recheck use this same value, so
        // a HEAD that moves during planning cannot slip a commit past checks made on an earlier one.
        let mut w = w.clone();
        if let Err(m) = not_a_link(&w.path) {
            problems.push(format!("{}: {m}", w.name));
            continue;
        }
        // a prunable record's folder has lost its link to the repository, so HEAD cannot be read there (and it is refused below anyway)
        let on_disk = match exists_strict(&w.path) {
            Ok(e) => e,
            Err(e) => {
                problems.push(format!("{}: {e}", w.name));
                continue;
            }
        };
        let folder_exists = !w.missing && w.prunable.is_none() && on_disk;
        let head_args: &[&str] = &["rev-parse", "--verify", "HEAD"];
        let resolved = if folder_exists {
            git_mut(&w.path, head_args)
        } else {
            git_mut(repo, &["rev-parse", "--verify", &format!("{}^{{commit}}", w.head)])
        };
        match resolved {
            Ok(h) => w.head = h.trim().to_string(),
            Err(e) => {
                problems.push(format!("{}: could not read HEAD ({e})", w.name));
                continue;
            }
        }
        // A bundle holds branches. A HEAD that no local branch contains would be lost with the worktree: a detached one, or one whose
        // branch was moved elsewhere while the folder was gone. For a record whose folder is already gone, pruning it would drop the
        // only reference to that commit.
        {
            let contained = git_mut(repo, &["for-each-ref", "--contains", &w.head, "--count=1", "--format=%(refname)", "refs/heads"]);
            if !matches!(&contained, Ok(o) if !o.trim().is_empty()) {
                problems.push(format!(
                    "{} has HEAD at {} that no local branch contains (detached, or its branch moved on), so a branch backup would not hold it; create a branch there first",
                    w.name, w.head
                ));
            }
        }
        match has_gitlinks(repo, &w.head) {
            Ok(false) => {}
            Ok(true) => problems.push(format!("{} uses submodules, whose commits and edits a branch backup cannot hold", w.name)),
            Err(e) => problems.push(format!("{}: {e}", w.name)),
        }
        let folder_gone = w.missing || !on_disk;
        if !folder_gone && w.prunable.is_some() {
            // git calls the record prunable although the folder is there (damaged link metadata): it could hold edits, and pruning
            // would only drop the record and leave them behind, which is not a cleanup this action can back up.
            problems.push(format!("{} is marked prunable by git but its folder still exists; run `git worktree repair` or remove it yourself", w.name));
            continue;
        }
        if folder_gone {
            // A worktree on an unmounted or unreachable drive looks missing too, and pruning its record would drop its only reference.
            let parent_ok = Path::new(&w.path).parent().map(|p| p.exists()).unwrap_or(false);
            if !parent_ok {
                problems.push(format!(
                    "{} lives under a folder that is also missing (unmounted drive?). Reconnect it, or run `git worktree prune` yourself",
                    w.name
                ));
            }
            stale = true;
            stale_paths.push(w.path.clone());
            stale_heads.push(w.head.clone());
            continue;
        }
        // Looked at fresh for every worktree, whatever status the snapshot gave it: the snapshot only lists ignored files for
        // SAFE and ABANDONED worktrees, and a forced removal would delete a `.env` or local database in any other.
        for m in fresh_problems(&w.path, ack_no_process_check) {
            problems.push(format!("{}: {m}", w.name));
        }
        worktrees.push(w);
    }
    if !problems.is_empty() {
        return Err(format!("not deleting anything: {}", problems.join("; ")));
    }
    // `is_default` protects the default branch only if the detected name really is a local branch: origin/HEAD can be stale, and then the
    // real local main would look like any other branch.
    if git_mut(repo, &["rev-parse", "--verify", "-q", &format!("refs/heads/{}", snap.default_branch)]).is_err() {
        problems.push(format!(
            "the default branch `{}` is not a local branch (a stale origin/HEAD?), so it cannot be protected; fix origin/HEAD or create the branch first",
            snap.default_branch
        ));
    }
    let mut branches: Vec<(String, String)> = Vec::new();
    for b in snap.branches.iter().filter(|b| github_default != Some(b.name.as_str())).filter(|b| !b.is_default && !b.is_current && !b.name.starts_with('-')) {
        let deletable_later = match &b.worktree {
            // a branch held by a worktree can go once that worktree is removed; one held by the main checkout never can
            Some(path) => stale_paths.iter().any(|p| canon(p) == canon(path)) || worktrees.iter().any(|w| canon(&w.path) == canon(path)),
            None => true,
        };
        if !deletable_later {
            continue;
        }
        // the snapshot holds abbreviated ids; everything below compares and deletes by the full one
        match git_mut(repo, &["rev-parse", "--verify", &format!("refs/heads/{}", b.name)]) {
            Ok(full) => branches.push((b.name.clone(), full.trim().to_string())),
            Err(e) => problems.push(format!("could not resolve branch {} ({e})", b.name)),
        }
    }
    // Submodules: a bundle holds the superproject only, so a branch pointing at a submodule commit that exists nowhere else
    // could not be restored. Any branch about to go that contains a gitlink is refused, and so is one that cannot be inspected.
    let mut with_modules: Vec<String> = Vec::new();
    for (name, tip) in &branches {
        match has_gitlinks(repo, tip) {
            Ok(false) => {}
            Ok(true) => with_modules.push(name.clone()),
            Err(e) => problems.push(e),
        }
    }
    if !with_modules.is_empty() {
        problems.push(format!("{} use(s) submodules, whose commits and edits a branch backup cannot hold", with_modules.join(", ")));
    }
    let mut revs: Vec<String> = branches.iter().map(|(_, t)| t.clone()).chain(worktrees.iter().map(|w| w.head.clone())).chain(stale_heads.iter().cloned()).collect();
    revs.sort();
    revs.dedup();
    match history_has_submodules(repo, &revs) {
        Ok(false) => {}
        Ok(true) => problems.push("the history of a branch or worktree being removed has used submodules, whose commits a branch backup cannot hold".to_string()),
        Err(e) => problems.push(e),
    }
    if !problems.is_empty() {
        return Err(format!("not deleting anything: {}", problems.join("; ")));
    }
    Ok(ArchivePlan { worktrees, stale, stale_paths, stale_heads, branches })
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

/// Fast-forwards the branch checked out in `path` to its upstream. Never creates a merge commit, rebases or overwrites a local
/// file: it refuses a detached or diverged branch, uncommitted changes, and a worktree a program other than an idle shell is using.
pub fn pull_worktree(repo: &str, path: &str, ack_no_process_check: bool) -> ActionResult {
    match pull_checked(repo, path, ack_no_process_check) {
        Ok(r) => r,
        Err(e) => refuse(e),
    }
}

fn pull_checked(repo: &str, path: &str, ack: bool) -> Result<ActionResult, String> {
    let snap = git::snapshot(repo)?;
    let target = canon(path);
    let w = snap.worktrees.iter().find(|w| canon(&w.path) == target).ok_or("that path is not a worktree of this repository")?;
    if w.missing || w.prunable.is_some() {
        return Err("the worktree folder is missing".into());
    }
    let branch = w.branch.clone().ok_or("not pulling: this worktree is not on a branch")?;
    let setting = |key: &str| git::run(&w.path, &["config", "--get", &format!("branch.{branch}.{key}")]).map(|s| s.trim().to_string());
    let remote = setting("remote").map_err(|_| format!("not pulling: {branch} has no upstream"))?;
    if remote.starts_with('-') {
        return Err("not pulling: the upstream remote has an unsafe name".into());
    }
    // "." is an upstream that is another local branch: there is nothing to fetch.
    if remote != "." {
        git::run_mut(&w.path, &["fetch", "--prune", &remote], Duration::from_secs(180)).map_err(|e| format!("could not fetch from {remote}: {e}"))?;
    }
    let upstream = git::run(&w.path, &["rev-parse", "--verify", "@{upstream}^{commit}"])
        .map_err(|_| format!("not pulling: the upstream of {branch} no longer exists"))?
        .trim()
        .to_string();

    // the fetch can take minutes: read the worktree again before touching its files
    let snap = git::snapshot(repo)?;
    let w = snap.worktrees.iter().find(|w| canon(&w.path) == target).ok_or("the worktree is gone")?;
    if w.branch.as_deref() != Some(branch.as_str()) {
        return Err("not pulling: the worktree switched branches meanwhile".into());
    }
    let head = full_head(&w.path)?;
    if contains(&w.path, &head, &upstream) {
        return Ok(ok("already up to date", None));
    }
    if !contains(&w.path, &upstream, &head) {
        return Err(format!("not pulling: {branch} and its upstream have both moved on, so this is not a fast-forward. Merge or rebase it yourself."));
    }
    if w.dirty.staged + w.dirty.modified + w.dirty.conflicted > 0 {
        return Err("not pulling: the worktree has uncommitted changes".into());
    }
    in_use_guard(&w.path, &snap.worktrees, ack)?;
    git_mut(&w.path, &["merge", "--ff-only", "--no-autostash", "--no-overwrite-ignore", &upstream])
        .map_err(|e| format!("could not fast-forward: {e}"))?;
    Ok(ok_with_undo(
        format!("pulled {branch} in {}", w.name),
        undo_command(&[Word::Lit("git"), Word::Lit("-C"), Word::Val(&w.path), Word::Lit("reset"), Word::Lit("--keep"), Word::Lit(&head)]),
        || format!("run git reset --keep {head} inside {}", w.path),
    ))
}

/// Like `process_guard`, for changing files in place: an idle shell holds none, and a program inside a worktree nested in this one
/// (the main checkout often holds the others) is not using this one.
fn in_use_guard(path: &str, all: &[git::Worktree], ack_no_check: bool) -> Result<(), String> {
    let here = canon(path);
    let nested: Vec<String> = all.iter().map(|w| canon(&w.path)).filter(|p| git::is_inside(Path::new(p), Path::new(&here)) && *p != here).collect();
    match proc::active_guard(&[path.to_string()]) {
        Ok(live) => {
            let names: Vec<String> = live
                .iter()
                .filter(|p| p.kind != "shell" && !nested.iter().any(|n| git::is_inside(Path::new(&p.cwd), Path::new(n))))
                .map(|p| format!("{} (pid {})", p.label, p.pid))
                .collect();
            if names.is_empty() { Ok(()) } else { Err(format!("not pulling: still in use by {}", names.join(", "))) }
        }
        Err(_) if ack_no_check => Ok(()),
        Err(e) => Err(format!("not pulling: cannot check whether programs are running inside this worktree ({e})")),
    }
}

// ------------------------------------------------------ reset to main ----
//
// "All work is finished: remove the worktrees and start again from the default branch." Nothing is removed on the strength of
// remote-tracking refs: the remote is asked what it holds now, and a commit counts as safe only if one of those heads contains it
// or a merged pull request had exactly that head. A matching patch is not enough: the default branch may have reverted it since. `git worktree remove` is used without
// --force. It deletes ignored files, so those that cannot be rebuilt are first copied out and compared byte for byte.

/// One worktree as `reset_plan` found it.
#[cfg(feature = "reset")]
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ResetWorktree {
    pub path: String,
    pub name: String,
    pub branch: Option<String>,
    /// Full commit id of HEAD.
    pub head: String,
    pub ok: bool,
    /// Why it stays (when `ok` is false), or what proves its commits are safe.
    pub reasons: Vec<String>,
    /// Ignored folders and files that will be deleted because a build recreates them.
    pub rebuildable: Vec<String>,
    /// Ignored files that exist only here: copied to the backup folder before removal.
    pub keep: Vec<String>,
    /// Size of the worktree folder.
    pub bytes: u64,
}

#[cfg(feature = "reset")]
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ResetBranch {
    pub name: String,
    pub tip: String,
    pub ok: bool,
    pub reason: String,
}

#[cfg(feature = "reset")]
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ResetPlan {
    pub default_branch: String,
    /// What the remote says the default branch is now.
    pub default_tip: String,
    pub worktrees: Vec<ResetWorktree>,
    pub branches: Vec<ResetBranch>,
    /// Stashes stay in the repository; they are only counted so the person knows.
    pub stashes: u32,
}

/// What the person saw and agreed to. Anything that moved since is left alone.
#[cfg(feature = "reset")]
#[derive(serde::Deserialize, Clone, Debug)]
pub struct ResetTarget {
    /// A worktree path or a branch name.
    pub id: String,
    /// The full commit id shown for it.
    pub commit: String,
}

#[cfg(feature = "reset")]
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ResetReport {
    pub ok: bool,
    pub done: Vec<String>,
    pub skipped: Vec<String>,
    pub undo: Vec<String>,
    pub backup: Option<String>,
}

/// Lists the remote's branches as (name, commit id).
#[cfg(feature = "reset")]
type Heads<'a> = dyn Fn(&str) -> Result<Vec<(String, String)>, String> + 'a;

/// The questions only the remote can answer. A parameter so tests can stand in for it; private, so no caller can supply evidence.
#[cfg(feature = "reset")]
struct Remote<'a> {
    fetch: &'a dyn Fn(&str) -> Result<(), String>,
    heads: &'a Heads<'a>,
    merged: &'a crate::prmerge::Lookup<'a>,
    open: &'a dyn Fn(&str, &str) -> Result<bool, String>,
}

#[cfg(feature = "reset")]
fn live_fetch(repo: &str) -> Result<(), String> {
    git::run_mut(repo, &["fetch", "--prune", "origin"], Duration::from_secs(180)).map(|_| ())
}

#[cfg(feature = "reset")]
fn live_heads(repo: &str) -> Result<Vec<(String, String)>, String> {
    let out = git::run(repo, &["ls-remote", "--heads", "origin"])?;
    Ok(out.lines().filter_map(|l| l.split_once('\t')).filter_map(|(oid, r)| Some((r.strip_prefix("refs/heads/")?.to_string(), oid.to_string()))).collect())
}

/// Pull requests are only asked about when `origin` is on github.com; for any other remote the live heads are the only proof.
#[cfg(feature = "reset")]
fn on_github(repo: &str) -> bool {
    git::run(repo, &["remote", "get-url", "origin"]).map(|u| u.contains("github.com")).unwrap_or(false)
}

#[cfg(feature = "reset")]
fn live_merged(repo: &str, branch: &str) -> Result<Vec<crate::prmerge::MergedPr>, String> {
    if on_github(repo) { crate::prmerge::lookup_gh(repo, branch) } else { Ok(Vec::new()) }
}

#[cfg(feature = "reset")]
fn live_open(repo: &str, branch: &str) -> Result<bool, String> {
    if on_github(repo) { crate::prmerge::has_open_pr(repo, branch) } else { Ok(false) }
}

#[cfg(feature = "reset")]
const LIVE: Remote<'static> = Remote { fetch: &live_fetch, heads: &live_heads, merged: &live_merged, open: &live_open };

#[cfg(feature = "reset")]
struct Truth {
    default_branch: String,
    default_tip: String,
    heads: Vec<(String, String)>,
}

#[cfg(feature = "reset")]
fn truth(repo: &str, default_branch: &str, remote: &Remote) -> Result<Truth, String> {
    real_history(repo)?;
    (remote.fetch)(repo).map_err(|e| format!("could not fetch from origin, so nothing can be verified: {e}"))?;
    let heads = (remote.heads)(repo).map_err(|e| format!("could not ask origin what it holds: {e}"))?;
    let default_tip = heads
        .iter()
        .find(|(n, _)| n == default_branch)
        .map(|(_, o)| o.clone())
        .ok_or_else(|| format!("origin has no branch named {default_branch}"))?;
    Ok(Truth { default_branch: default_branch.to_string(), default_tip, heads })
}

/// "Is this commit in that one" must be answered from the real history.
#[cfg(feature = "reset")]
fn real_history(repo: &str) -> Result<(), String> {
    let common = git::run(repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    let replaced = !git::run(repo, &["for-each-ref", "--count=1", "refs/replace"])?.trim().is_empty();
    let shallow = git::run(repo, &["rev-parse", "--is-shallow-repository"])?.trim() == "true";
    if replaced || shallow || Path::new(common.trim()).join("info").join("grafts").exists() {
        return Err("this repository has replace refs, grafts or a shallow history, so what the remote holds cannot be proven".into());
    }
    Ok(())
}

fn contains(repo: &str, holder: &str, commit: &str) -> bool {
    git::run(repo, &["merge-base", "--is-ancestor", commit, holder]).is_ok()
}

/// How we know `commit` is not only on this machine, or why we do not.
#[cfg(feature = "reset")]
fn proof(repo: &str, commit: &str, branch: Option<&str>, t: &Truth, remote: &Remote) -> Result<String, String> {
    let main = &t.default_branch;
    if contains(repo, &t.default_tip, commit) {
        return Ok(format!("in {main} on origin"));
    }
    let mut asked = None;
    if let Some(b) = branch {
        match (remote.merged)(repo, b) {
            Ok(prs) => {
                if let Some(pr) = crate::prmerge::proves(&prs, commit, main) {
                    return Ok(format!("merged by pull request #{}", pr.number));
                }
            }
            Err(e) => asked = Some(e),
        }
    }
    if let Some((name, _)) = t.heads.iter().find(|(_, oid)| contains(repo, oid, commit)) {
        return Ok(format!("pushed: held by {name} on origin"));
    }
    Err(match asked {
        Some(e) => format!("its commits are not on origin, and GitHub could not be asked about a merged pull request ({e})"),
        None => "it has commits that are not on origin".to_string(),
    })
}

/// No open pull request, or the reason to leave the branch.
#[cfg(feature = "reset")]
fn no_open_pr(repo: &str, branch: &str, remote: &Remote) -> Result<(), String> {
    match (remote.open)(repo, branch) {
        Ok(false) => Ok(()),
        Ok(true) => Err("it has an open pull request".into()),
        Err(e) => Err(format!("could not check for an open pull request ({e})")),
    }
}

/// Folder names a build or package manager recreates, at any depth. Longer than the list that guards `remove_worktree`, because here
/// the person sees every entry first and files that look like secrets or data inside them are still kept.
#[cfg(feature = "reset")]
const BUILD_DIRS: &[&str] = &[
    "node_modules", "__pycache__", "target", "dist", "build", "out", "gen", "autogenerated", "coverage", ".next", ".nuxt", ".turbo",
    ".cache", ".parcel-cache", ".venv", "venv", ".pytest_cache", ".mypy_cache", ".ruff_cache", ".gradle", "Pods", "DerivedData",
    ".vite", ".svelte-kit", ".angular",
];

#[cfg(feature = "reset")]
const REGENERABLE_ANYWHERE_RESET: &[&str] = &["node_modules", "__pycache__", ".DS_Store"];

#[cfg(feature = "reset")]
fn looks_precious(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == ".env"
        || n.starts_with(".env.")
        || [".env", ".pem", ".key", ".p12", ".pfx", ".jks", ".keystore", ".db", ".sqlite", ".sqlite3"].iter().any(|s| n.ends_with(s))
}

/// Size of everything at `p` (links are not followed), collecting into `precious` the files that look like secrets or data.
/// `.git` anywhere below means another repository lives there, which is reported as an error.
#[cfg(feature = "reset")]
fn measure(p: &Path, root: &Path, top: bool, precious: &mut Vec<String>) -> Result<u64, String> {
    let meta = std::fs::symlink_metadata(p).map_err(|e| format!("cannot inspect {} ({e})", p.display()))?;
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // the worktree's own `.git` file is the one that belongs there
    if !top && name == ".git" && p.parent() != Some(root) {
        return Err(format!("another git repository is inside it ({})", p.display()));
    }
    if !meta.is_dir() {
        if looks_precious(&name) {
            if let Ok(rel) = p.strip_prefix(root) {
                precious.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
        return Ok(meta.len());
    }
    let mut total = 0;
    for e in std::fs::read_dir(p).map_err(|e| format!("cannot read {} ({e})", p.display()))? {
        let e = e.map_err(|e| format!("cannot read {} ({e})", p.display()))?;
        total += measure(&e.path(), root, false, precious)?;
    }
    Ok(total)
}

/// The ignored entries of a worktree, split into what a build recreates and what exists only here.
#[cfg(feature = "reset")]
fn sort_ignored(path: &str) -> Result<(Vec<String>, Vec<String>), String> {
    let out = git::run(path, &["status", "--porcelain=v1", "-z", "--untracked-files=normal", "--ignored=matching"])?;
    let root = Path::new(path);
    let (mut rebuildable, mut keep) = (Vec::new(), Vec::new());
    for p in out.split('\0').filter_map(|e| e.strip_prefix("!! ")) {
        let p = p.trim_end_matches('/').to_string();
        let full = root.join(&p);
        let is_dir = std::fs::symlink_metadata(&full).map(|m| m.is_dir()).map_err(|e| format!("cannot inspect {p} ({e})"))?;
        let parts: Vec<&str> = p.split('/').collect();
        // a whole ignored folder a build makes; a single ignored file only where nobody writes by hand
        let built = (is_dir && parts.iter().any(|c| BUILD_DIRS.contains(c) || c.starts_with("test-results")))
            || parts.iter().any(|c| REGENERABLE_ANYWHERE_RESET.contains(c))
            || p.ends_with(".pyc");
        let mut precious = Vec::new();
        measure(&full, root, false, &mut precious)?;
        if built {
            // packages ship sample certificates and databases; those come back with the install
            precious.retain(|f| !f.split('/').any(|c| c == "node_modules"));
            keep.extend(precious);
            rebuildable.push(p);
        } else {
            keep.push(p);
        }
    }
    Ok((rebuildable, keep))
}

/// Everything about one worktree, apart from the remote, that makes removing it unsafe.
#[cfg(feature = "reset")]
fn local_problems(w: &git::Worktree, all: &[git::Worktree], ack_no_process_check: bool) -> Vec<String> {
    let mut problems = Vec::new();
    if let Some(r) = &w.locked {
        problems.push(format!("it is locked ({r})"));
    }
    // asked directly: a status that fails must not read as "clean"
    match git::run(&w.path, &["status", "--porcelain", "--untracked-files=normal"]) {
        Ok(s) if s.trim().is_empty() => {}
        Ok(s) => problems.push(format!("{} uncommitted or untracked path(s)", s.lines().count())),
        Err(e) => problems.push(format!("its status cannot be read ({e})")),
    }
    // files marked assume-unchanged or skip-worktree can hold edits that status never shows
    match git::run(&w.path, &["ls-files", "-v"]) {
        Ok(s) if s.lines().any(|l| l.starts_with(|c: char| c.is_ascii_lowercase() || c == 'S')) => {
            problems.push("some files are marked assume-unchanged or skip-worktree, so edits to them would be invisible".into())
        }
        Ok(_) => {}
        Err(e) => problems.push(format!("its index cannot be read ({e})")),
    }
    match git::run(&w.path, &["rev-parse", "--path-format=absolute", "--git-dir"]) {
        Ok(dir) => {
            let dir = Path::new(dir.trim());
            if ["rebase-merge", "rebase-apply", "MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG"].iter().any(|f| dir.join(f).exists()) {
                problems.push("a merge, rebase, cherry-pick or bisect is in progress".into());
            }
        }
        Err(e) => problems.push(format!("its git folder cannot be found ({e})")),
    }
    let root = Path::new(&w.path);
    if all.iter().any(|o| o.path != w.path && git::is_inside(Path::new(&o.path), root)) {
        problems.push("another worktree lives inside it".into());
    }
    if let Err(m) = process_guard(&w.path, ack_no_process_check) {
        problems.push(m);
    }
    problems
}

fn full_head(path: &str) -> Result<String, String> {
    git::run(path, &["rev-parse", "--verify", "HEAD"]).map(|s| s.trim().to_string())
}

#[cfg(feature = "reset")]
fn check_worktree(repo: &str, w: &git::Worktree, all: &[git::Worktree], t: &Truth, remote: &Remote, ack: bool) -> ResetWorktree {
    let mut problems = local_problems(w, all, ack);
    let mut proven = None;
    let head = full_head(&w.path).unwrap_or_default();
    if head.is_empty() {
        problems.push("HEAD cannot be read".into());
    } else {
        match proof(repo, &head, w.branch.as_deref(), t, remote) {
            Ok(p) => proven = Some(p),
            Err(e) => problems.push(e),
        }
    }
    if let Some(b) = &w.branch {
        if let Err(e) = no_open_pr(repo, b, remote) {
            problems.push(e);
        }
    }
    let (mut rebuildable, mut keep, mut bytes) = (Vec::new(), Vec::new(), 0);
    match sort_ignored(&w.path).and_then(|s| Ok((s, measure(Path::new(&w.path), Path::new(&w.path), true, &mut Vec::new())?))) {
        Ok(((r, k), n)) => (rebuildable, keep, bytes) = (r, k, n),
        Err(e) => problems.push(e),
    }
    let ok = problems.is_empty();
    ResetWorktree {
        path: w.path.clone(),
        name: w.name.clone(),
        branch: w.branch.clone(),
        head,
        ok,
        reasons: if ok { proven.into_iter().collect() } else { problems },
        rebuildable,
        keep,
        bytes,
    }
}

/// Fetches, asks the remote what it holds, and reports what `reset_to_main` would remove and what it would leave. Removes nothing.
#[cfg(feature = "reset")]
pub fn reset_plan(repo: &str, ack_no_process_check: bool) -> Result<ResetPlan, String> {
    reset_plan_with(repo, ack_no_process_check, &LIVE)
}

#[cfg(feature = "reset")]
fn reset_plan_with(repo: &str, ack: bool, remote: &Remote) -> Result<ResetPlan, String> {
    let snap = git::snapshot(repo)?;
    let t = truth(repo, &snap.default_branch, remote)?;
    // the snapshot is taken again: the fetch may have changed what it says
    let snap = git::snapshot(repo)?;
    let worktrees: Vec<ResetWorktree> = snap
        .worktrees
        .iter()
        .filter(|w| !w.is_main && !w.missing && w.prunable.is_none())
        .map(|w| check_worktree(repo, w, &snap.worktrees, &t, remote, ack))
        .collect();
    let mut branches = Vec::new();
    for b in snap.branches.iter().filter(|b| !b.is_default) {
        let tip = git::run(repo, &["rev-parse", "--verify", &format!("refs/heads/{}", b.name)])?.trim().to_string();
        let held = worktrees.iter().find(|w| w.branch.as_deref() == Some(b.name.as_str()));
        let verdict = match held {
            Some(w) if !w.ok => Err("its worktree stays".to_string()),
            _ if held.is_none() && b.worktree.is_some() && !b.is_current => Err("it is checked out in a worktree".to_string()),
            _ => no_open_pr(repo, &b.name, remote).and_then(|_| proof(repo, &tip, Some(&b.name), &t, remote)),
        };
        let (ok, reason) = match verdict {
            Ok(r) => (true, r),
            Err(r) => (false, r),
        };
        branches.push(ResetBranch { name: b.name.clone(), tip, ok, reason });
    }
    Ok(ResetPlan { default_branch: t.default_branch, default_tip: t.default_tip, worktrees, branches, stashes: snap.stashes.len() as u32 })
}

/// Copy `from` to `to` (which must not exist) and compare the bytes. Links are recreated, never followed.
#[cfg(feature = "reset")]
fn copy_verified(from: &Path, to: &Path) -> Result<(), String> {
    let err = |e: std::io::Error| format!("could not back up {} ({e})", from.display());
    let meta = std::fs::symlink_metadata(from).map_err(err)?;
    if meta.is_dir() {
        std::fs::create_dir_all(to).map_err(err)?;
        for e in std::fs::read_dir(from).map_err(err)? {
            let e = e.map_err(err)?;
            copy_verified(&e.path(), &to.join(e.file_name()))?;
        }
        return Ok(());
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(err)?;
    }
    // a file can be listed twice (inside a kept folder, say); the first copy is checked again rather than overwritten
    let exists = std::fs::symlink_metadata(to).is_ok();
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(from).map_err(err)?;
        #[cfg(unix)]
        if !exists {
            std::os::unix::fs::symlink(&target, to).map_err(err)?;
        }
        return match std::fs::read_link(to) {
            Ok(t) if t == target => Ok(()),
            _ => Err(format!("could not back up the link {}", from.display())),
        };
    }
    if !meta.is_file() {
        return Err(format!("{} is not a regular file and cannot be backed up", from.display()));
    }
    if !exists {
        std::fs::copy(from, to).map_err(err)?;
    }
    if !same_bytes(from, to).map_err(err)? {
        return Err(format!("the backup of {} does not match it", from.display()));
    }
    std::fs::File::open(to).and_then(|f| f.sync_all()).map_err(err)
}

#[cfg(feature = "reset")]
fn same_bytes(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let (mut a, mut b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut x, mut y) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let n = a.read(&mut x)?;
        if n == 0 {
            return Ok(true);
        }
        b.read_exact(&mut y[..n])?;
        if x[..n] != y[..n] {
            return Ok(false);
        }
    }
}

/// Removes the agreed worktrees and branches after proving each one again, then brings the default branch up to the remote's.
/// `backup_dir` receives the ignored files that cannot be rebuilt. Never uses --force.
#[cfg(feature = "reset")]
pub fn reset_to_main(
    repo: &str,
    worktrees: &[ResetTarget],
    branches: &[ResetTarget],
    backup_dir: &str,
    ack_no_process_check: bool,
) -> Result<ResetReport, String> {
    reset_to_main_with(repo, worktrees, branches, backup_dir, ack_no_process_check, &LIVE)
}

#[cfg(feature = "reset")]
fn reset_to_main_with(
    repo: &str,
    worktrees: &[ResetTarget],
    branches: &[ResetTarget],
    backup_dir: &str,
    ack: bool,
    remote: &Remote,
) -> Result<ResetReport, String> {
    let backup_root = Path::new(backup_dir);
    if !backup_root.is_absolute() {
        return Err("choose a backup folder with a full path".into());
    }
    let snap = git::snapshot(repo)?;
    if git::repo_roots(repo)?.iter().any(|r| git::is_inside(backup_root, r)) {
        return Err("the backup folder must be outside the repository and its worktrees".into());
    }
    let t = truth(repo, &snap.default_branch, remote)?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let run_dir = backup_root.join(format!("reset-{stamp}"));
    let mut report = ResetReport::default();
    // restoring a worktree needs its branch, so branch commands are listed first
    let mut worktree_undo = Vec::new();

    for target in worktrees {
        // read afresh for every worktree: earlier removals and other programs change the picture
        let snap = git::snapshot(repo)?;
        let want = canon(&target.id);
        let Some(w) = snap.worktrees.iter().find(|w| !w.is_main && canon(&w.path) == want) else {
            report.skipped.push(format!("{}: no longer a worktree of this repository", target.id));
            continue;
        };
        match remove_one(repo, w, &snap.worktrees, target, &t, &run_dir, ack, remote) {
            Ok(kept) => {
                if kept {
                    report.backup = Some(run_dir.to_string_lossy().into_owned());
                }
                let restore = w.branch.clone().unwrap_or_else(|| target.commit.clone());
                if let Some(u) = undo_command(&[Word::Lit("git"), Word::Lit("-C"), Word::Val(repo), Word::Lit("worktree"), Word::Lit("add"), Word::Val(&w.path), Word::Val(&restore)]) {
                    worktree_undo.push(u);
                }
                report.done.push(format!("removed worktree {}", w.name));
            }
            Err(e) => report.skipped.push(format!("{}: {e}", w.name)),
        }
    }

    // the main checkout first, so a branch it was sitting on is free to be deleted
    match update_default(repo, &t, remote) {
        Ok(m) => report.done.push(m),
        Err(e) => report.skipped.push(format!("{}: {e}", t.default_branch)),
    }

    for target in branches {
        let name = target.id.as_str();
        let checked = (|| {
            if name.starts_with('-') || name == t.default_branch {
                return Err("refusing to delete it".to_string());
            }
            no_open_pr(repo, name, remote)?;
            proof(repo, &target.commit, Some(name), &t, remote)?;
            delete_branch_at(repo, name, &target.commit)
        })();
        match checked {
            Ok(()) => {
                if let Some(u) = undo_command(&[Word::Lit("git"), Word::Lit("-C"), Word::Val(repo), Word::Lit("branch"), Word::Val(name), Word::Val(&target.commit)]) {
                    report.undo.push(u);
                }
                report.done.push(format!("deleted branch {name}"));
            }
            Err(e) => report.skipped.push(format!("branch {name}: {e}")),
        }
    }
    report.undo.append(&mut worktree_undo);
    report.ok = report.skipped.is_empty();
    Ok(report)
}

/// Returns whether anything was backed up.
#[cfg(feature = "reset")]
#[allow(clippy::too_many_arguments)]
fn remove_one(
    repo: &str,
    w: &git::Worktree,
    all: &[git::Worktree],
    target: &ResetTarget,
    t: &Truth,
    run_dir: &Path,
    ack: bool,
    remote: &Remote,
) -> Result<bool, String> {
    let checked = check_worktree(repo, w, all, t, remote, ack);
    if !checked.ok {
        return Err(checked.reasons.join("; "));
    }
    if checked.head != target.commit {
        return Err("it moved since you looked; verify again".into());
    }
    let dir = run_dir.join(format!("{}-{:08x}", safe_component(&w.name), fnv1a(&w.path)));
    if !checked.keep.is_empty() {
        if !run_dir.is_dir() {
            let made = run_dir.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| create_private_dir(&run_dir.to_string_lossy()));
            made.map_err(|e| format!("could not create the backup folder ({e})"))?;
        }
        for rel in &checked.keep {
            copy_verified(&Path::new(&w.path).join(rel), &dir.join(rel))?;
        }
    }
    // looked at again right before removing: a file written since would be deleted without a copy
    let problems = local_problems(w, all, ack);
    if !problems.is_empty() {
        return Err(problems.join("; "));
    }
    let (_, keep) = sort_ignored(&w.path)?;
    if keep != checked.keep || full_head(&w.path)? != target.commit {
        return Err("it changed while being backed up; verify again".into());
    }
    for rel in &keep {
        copy_verified(&Path::new(&w.path).join(rel), &dir.join(rel))?;
    }
    git_mut(repo, &["worktree", "remove", "--", &w.path])?;
    Ok(!keep.is_empty())
}

/// Puts the main checkout on the default branch at the remote's commit, only ever by fast-forward.
#[cfg(feature = "reset")]
fn update_default(repo: &str, t: &Truth, remote: &Remote) -> Result<String, String> {
    let snap = git::snapshot(repo)?;
    let name = t.default_branch.as_str();
    let full = format!("refs/heads/{name}");
    let tip = t.default_tip.as_str();
    let local = git::run(repo, &["rev-parse", "--verify", &full]).map(|s| s.trim().to_string()).ok();
    if let Some(local) = &local {
        if !contains(repo, tip, local) {
            return Err(format!("it has commits that origin's {name} does not, so it was not updated"));
        }
    }
    let Some(main) = snap.worktrees.iter().find(|w| w.is_main) else {
        let old = local.unwrap_or_default();
        if snap.worktrees.iter().any(|w| w.branch.as_deref() == Some(name)) {
            return Err("it is checked out in a worktree, so it was not updated".into());
        }
        git_mut(repo, &["update-ref", &full, tip, &old])?;
        return Ok(format!("{name} is at origin's {name}"));
    };
    if main.dirty.staged + main.dirty.modified + main.dirty.conflicted > 0 {
        return Err("the main checkout has uncommitted changes, so it was not touched".into());
    }
    if main.branch.as_deref() != Some(name) {
        let head = full_head(&main.path)?;
        proof(repo, &head, main.branch.as_deref(), t, remote).map_err(|e| format!("the main checkout stays where it is: {e}"))?;
        git_mut(&main.path, &["switch", "--no-overwrite-ignore", name]).map_err(|e| format!("could not switch to it: {e}"))?;
    }
    git_mut(&main.path, &["merge", "--ff-only", "--no-overwrite-ignore", tip]).map_err(|e| format!("could not fast-forward: {e}"))?;
    Ok(format!("main checkout is on {name}, up to date with origin"))
}

#[cfg(all(test, feature = "reset"))]
mod reset_tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn g(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    struct Fx {
        root: PathBuf,
        origin: PathBuf,
        repo: PathBuf,
    }

    impl Drop for Fx {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    impl Fx {
        fn new(tag: &str) -> Fx {
            let root = std::env::temp_dir().join(format!("wc-reset-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("repo")).unwrap();
            let root = PathBuf::from(canon(root.to_str().unwrap()));
            let fx = Fx { origin: root.join("origin.git"), repo: root.join("repo"), root };
            g(&fx.root, &["init", "-q", "--bare", "-b", "main", fx.origin.to_str().unwrap()]);
            g(&fx.repo, &["init", "-q", "-b", "main"]);
            for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0"), ("user.name", "t"), ("user.email", "t@example.com")] {
                g(&fx.repo, &["config", k, v]);
            }
            fx.commit(&fx.repo, ".gitignore", ".env\ndist/\n");
            g(&fx.repo, &["remote", "add", "origin", fx.origin.to_str().unwrap()]);
            g(&fx.repo, &["push", "-q", "-u", "origin", "main"]);
            g(&fx.repo, &["remote", "set-head", "origin", "main"]);
            fx
        }

        fn commit(&self, dir: &Path, file: &str, body: &str) -> String {
            std::fs::write(dir.join(file), body).unwrap();
            g(dir, &["add", "."]);
            g(dir, &["commit", "-q", "-m", file]);
            g(dir, &["rev-parse", "HEAD"])
        }

        fn worktree(&self, name: &str) -> PathBuf {
            let p = self.root.join(name);
            g(&self.repo, &["worktree", "add", "-q", "-b", name, p.to_str().unwrap(), "main"]);
            p
        }

        fn run<T>(&self, open: &[&str], f: impl FnOnce(&Remote) -> T) -> T {
            let asked = RefCell::new(Vec::<String>::new());
            let heads = |_: &str| {
                Ok(g(&self.origin, &["for-each-ref", "--format=%(refname:short) %(objectname)", "refs/heads"])
                    .lines()
                    .filter_map(|l| l.split_once(' '))
                    .map(|(n, o)| (n.to_string(), o.to_string()))
                    .collect())
            };
            let fetch = |repo: &str| {
                g(Path::new(repo), &["fetch", "-q", "--prune", "origin"]);
                Ok(())
            };
            let merged = |_: &str, _: &str| Ok(Vec::new());
            let is_open = |_: &str, b: &str| {
                asked.borrow_mut().push(b.to_string());
                Ok(open.contains(&b))
            };
            f(&Remote { fetch: &fetch, heads: &heads, merged: &merged, open: &is_open })
        }

        fn plan(&self, open: &[&str]) -> ResetPlan {
            self.run(open, |r| reset_plan_with(self.repo.to_str().unwrap(), true, r)).unwrap()
        }

        fn reset(&self, plan: &ResetPlan) -> ResetReport {
            let w: Vec<ResetTarget> = plan.worktrees.iter().filter(|w| w.ok).map(|w| ResetTarget { id: w.path.clone(), commit: w.head.clone() }).collect();
            let b: Vec<ResetTarget> = plan.branches.iter().filter(|b| b.ok).map(|b| ResetTarget { id: b.name.clone(), commit: b.tip.clone() }).collect();
            let backup = self.root.join("backup");
            self.run(&[], |r| reset_to_main_with(self.repo.to_str().unwrap(), &w, &b, backup.to_str().unwrap(), true, r)).unwrap()
        }
    }

    fn entry<'a>(p: &'a ResetPlan, name: &str) -> &'a ResetWorktree {
        p.worktrees.iter().find(|w| w.name == name).unwrap()
    }

    #[test]
    fn removes_finished_work_keeps_the_rest_and_backs_up_local_files() {
        let fx = Fx::new("flow");
        let done = fx.worktree("done");
        std::fs::write(done.join(".env"), "SECRET=1\n").unwrap();
        std::fs::create_dir_all(done.join("dist")).unwrap();
        std::fs::write(done.join("dist/app.js"), "built").unwrap();
        std::fs::write(done.join("dist/local.sqlite"), "data").unwrap();
        let pushed = fx.worktree("pushed");
        fx.commit(&pushed, "p.txt", "p");
        g(&pushed, &["push", "-q", "origin", "pushed"]);
        let unpushed = fx.worktree("unpushed");
        fx.commit(&unpushed, "u.txt", "u");
        let dirty = fx.worktree("dirty");
        std::fs::write(dirty.join("new.txt"), "x").unwrap();

        let plan = fx.plan(&[]);
        assert!(entry(&plan, "done").ok, "{:?}", entry(&plan, "done").reasons);
        assert!(entry(&plan, "pushed").ok, "{:?}", entry(&plan, "pushed").reasons);
        assert!(!entry(&plan, "unpushed").ok);
        assert!(!entry(&plan, "dirty").ok);
        assert_eq!(entry(&plan, "done").rebuildable, ["dist"]);
        let mut keep = entry(&plan, "done").keep.clone();
        keep.sort();
        assert_eq!(keep, [".env", "dist/local.sqlite"]);

        let report = fx.reset(&plan);
        assert!(report.ok, "{:?}", report.skipped);
        assert!(!done.exists() && !pushed.exists());
        assert!(unpushed.exists() && dirty.exists());
        let backup = PathBuf::from(report.backup.unwrap());
        let copy = std::fs::read_dir(&backup).unwrap().next().unwrap().unwrap().path();
        assert_eq!(std::fs::read_to_string(copy.join(".env")).unwrap(), "SECRET=1\n");
        assert_eq!(std::fs::read_to_string(copy.join("dist/local.sqlite")).unwrap(), "data");
        let left = g(&fx.repo, &["branch", "--format=%(refname:short)"]);
        assert_eq!(left.lines().collect::<Vec<_>>(), ["dirty", "main", "unpushed"]);
    }

    #[test]
    fn a_remote_rewritten_since_the_last_fetch_is_noticed() {
        let fx = Fx::new("rewritten");
        let w = fx.worktree("feature");
        fx.commit(&w, "f.txt", "f");
        g(&w, &["push", "-q", "origin", "feature"]);
        // gone from the remote, while the tracking ref here still says it is there
        g(&fx.origin, &["update-ref", "-d", "refs/heads/feature"]);
        let plan = fx.plan(&[]);
        assert!(!entry(&plan, "feature").ok, "{:?}", entry(&plan, "feature").reasons);
    }

    #[test]
    fn an_open_pull_request_keeps_the_worktree_and_a_moved_one_is_left() {
        let fx = Fx::new("open");
        let a = fx.worktree("a");
        let b = fx.worktree("b");
        assert!(!entry(&fx.plan(&["a"]), "a").ok);
        let plan = fx.plan(&[]);
        fx.commit(&b, "late.txt", "late");
        let report = fx.reset(&plan);
        assert!(!report.ok);
        assert!(b.exists(), "moved after it was shown");
        assert!(!a.exists());
    }

    #[test]
    fn hidden_edits_and_a_backup_inside_the_repository_are_refused() {
        let fx = Fx::new("hidden");
        let w = fx.worktree("w");
        g(&w, &["update-index", "--assume-unchanged", ".gitignore"]);
        std::fs::write(w.join(".gitignore"), "edited\n").unwrap();
        assert!(!entry(&fx.plan(&[]), "w").ok);
        let inside = fx.repo.join("backup");
        let r = fx.run(&[], |r| reset_to_main_with(fx.repo.to_str().unwrap(), &[], &[], inside.to_str().unwrap(), true, r));
        assert!(r.is_err());
    }

    #[test]
    fn a_reverted_change_and_a_hand_written_file_are_not_lost() {
        let fx = Fx::new("reverted");
        let w = fx.worktree("picked");
        let c = fx.commit(&w, "r.txt", "r");
        fx.commit(&fx.repo, "other.txt", "o");
        g(&fx.repo, &["cherry-pick", &c]);
        g(&fx.repo, &["revert", "--no-edit", "HEAD"]);
        g(&fx.repo, &["push", "-q", "origin", "main"]);
        assert!(!entry(&fx.plan(&[]), "picked").ok);

        let n = fx.worktree("notes");
        std::fs::write(fx.repo.join(".git/info/exclude"), "notes.txt\n").unwrap();
        std::fs::create_dir_all(n.join("gen")).unwrap();
        fx.commit(&n, "gen/tracked.txt", "t");
        g(&n, &["push", "-q", "origin", "notes"]);
        std::fs::write(n.join("gen/notes.txt"), "mine").unwrap();
        assert_eq!(entry(&fx.plan(&[]), "notes").keep, ["gen/notes.txt"]);
    }

    #[test]
    fn replace_refs_stop_the_verification_and_undo_restores_branches_first() {
        let fx = Fx::new("replace");
        fx.worktree("w");
        let report = fx.reset(&fx.plan(&[]));
        assert!(report.undo[0].contains(" branch "), "{:?}", report.undo);
        let head = g(&fx.repo, &["rev-parse", "HEAD"]);
        let other = fx.commit(&fx.repo, "x.txt", "x");
        g(&fx.repo, &["replace", &other, &head]);
        assert!(fx.run(&[], |r| reset_plan_with(fx.repo.to_str().unwrap(), true, r)).is_err());
    }

    #[test]
    fn an_ignored_file_in_the_main_checkout_is_never_overwritten() {
        for on_branch in [false, true] {
            let fx = Fx::new(if on_branch { "ignored-switch" } else { "ignored-ff" });
            let other = fx.root.join("other");
            g(&fx.root, &["clone", "-q", fx.origin.to_str().unwrap(), other.to_str().unwrap()]);
            std::fs::write(other.join(".env"), "theirs\n").unwrap();
            g(&other, &["add", "-f", ".env"]);
            g(&other, &["commit", "-q", "-m", "env"]);
            g(&other, &["push", "-q", "origin", "main"]);
            if on_branch {
                // local main already tracks it, while the checked-out branch only ignores it
                g(&fx.repo, &["switch", "-q", "-c", "side"]);
                g(&fx.repo, &["fetch", "-q", "origin"]);
                g(&fx.repo, &["branch", "-f", "main", "origin/main"]);
            }
            std::fs::write(fx.repo.join(".env"), "mine\n").unwrap();
            let report = fx.reset(&fx.plan(&[]));
            assert_eq!(std::fs::read_to_string(fx.repo.join(".env")).unwrap(), "mine\n", "on_branch={on_branch} {:?}", report);
            assert!(!report.ok);
        }
    }

    #[test]
    fn main_is_fast_forwarded_to_what_the_remote_holds() {
        let fx = Fx::new("ff");
        let other = fx.root.join("other");
        g(&fx.root, &["clone", "-q", fx.origin.to_str().unwrap(), other.to_str().unwrap()]);
        let tip = fx.commit(&other, "n.txt", "n");
        g(&other, &["push", "-q", "origin", "main"]);
        let report = fx.reset(&fx.plan(&[]));
        assert!(report.ok, "{:?}", report.skipped);
        assert_eq!(g(&fx.repo, &["rev-parse", "HEAD"]), tip);
    }
}

#[cfg(test)]
pub(crate) mod undo_tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// Runs `cmd` for real through every shell a user of this platform may paste it into (cmd and Windows PowerShell, plus PowerShell 7 if
    /// installed, on Windows; `sh` elsewhere). `reset` runs before each and `check` after each; returns a line for every shell it failed in.
    pub(crate) fn failures_in_host_shells(cmd: &str, scratch: &Path, reset: &dyn Fn(), check: &dyn Fn() -> bool) -> Vec<String> {
        std::fs::create_dir_all(scratch).unwrap();
        let mut runs: Vec<(&str, Command)> = Vec::new();
        if cfg!(windows) {
            let bat = scratch.join("undo.cmd");
            std::fs::write(&bat, format!("@echo off\r\nchcp 65001 >nul\r\n{cmd}\r\nexit /b %errorlevel%\r\n")).unwrap();
            let mut c = Command::new("cmd");
            c.arg("/D").arg("/C").arg(&bat);
            runs.push(("cmd", c));
            let ps1 = scratch.join("undo.ps1");
            // with a byte-order mark, so Windows PowerShell 5.1 reads it as UTF-8
            std::fs::write(&ps1, [b"\xEF\xBB\xBF".as_slice(), format!("{cmd}\r\nexit $LASTEXITCODE\r\n").as_bytes()].concat()).unwrap();
            for shell in ["powershell", "pwsh"] {
                let mut c = Command::new(shell);
                c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"]).arg(&ps1);
                if shell == "pwsh" && Command::new("pwsh").args(["-NoProfile", "-Command", "exit 0"]).output().is_err() {
                    continue; // PowerShell 7 is optional
                }
                runs.push((shell, c));
            }
        } else {
            let mut c = Command::new("sh");
            c.arg("-c").arg(cmd);
            runs.push(("sh", c));
        }
        let mut failed = Vec::new();
        for (name, mut c) in runs {
            reset();
            match c.current_dir(scratch).output() {
                Ok(o) if o.status.success() && check() => {}
                Ok(o) => failed.push(format!("{name}: exit {:?}, {}", o.status.code(), String::from_utf8_lossy(&o.stderr).trim())),
                Err(e) => failed.push(format!("{name}: could not start ({e})")),
            }
        }
        failed
    }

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

    /// A repository under a folder whose name has a space and an apostrophe, with a branch `done` that is merged into main.
    fn fixture(tag: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("wc undo it's {tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        g(&repo, &["init", "-q", "-b", "main"]);
        // no background maintenance or gc: git can prune a worktree record a test is still building
        for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0")] {
            g(&repo, &["config", k, v]);
        }
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        g(&repo, &["add", "."]);
        g(&repo, &["commit", "-q", "-m", "init"]);
        g(&repo, &["branch", "done"]);
        (root, repo)
    }

    #[test]
    fn the_posix_form_quotes_every_value_and_leaves_fixed_words_alone() {
        let c = posix_command(&[Word::Lit("git"), Word::Lit("-C"), Word::Val("/a b/it's"), Word::Lit("fetch"), Word::Val("refs/heads/*:refs/heads/restored/*")]);
        assert_eq!(c, r#"git -C '/a b/it'\''s' fetch 'refs/heads/*:refs/heads/restored/*'"#);
    }

    #[test]
    fn the_windows_form_has_no_single_quotes_when_cmd_and_powershell_can_share_it() {
        let c = windows_command(&[Word::Lit("git"), Word::Lit("-C"), Word::Val(r"C:\a b\it's\"), Word::Lit("fetch"), Word::Val("refs/heads/*:refs/heads/restored/*")]).unwrap();
        // forward slashes: git takes them, and a trailing backslash cannot escape the closing quote in Windows PowerShell 5.1
        assert_eq!(c, r#"git -C "C:/a b/it's/" fetch "refs/heads/*:refs/heads/restored/*""#);
        // `$` or a backtick would be expanded by PowerShell inside double quotes, `%` by cmd, and a typographic double quote ends the
        // string in PowerShell: no form is right in both shells, so there is no command (the caller says how to restore by hand)
        for odd in ["C:/a$b", "C:/a`b", "C:/a%b%", "C:/a\u{201C}b", "C:/a\u{201D}b", "C:/a\u{201E}b"] {
            assert_eq!(windows_command(&[Word::Lit("git"), Word::Lit("-C"), Word::Val(odd), Word::Lit("branch"), Word::Val("it's")]), None, "{odd}");
        }
        // typographic single quotes are ordinary characters inside double quotes in both shells
        assert_eq!(windows_command(&[Word::Val("a\u{2019}b")]).unwrap(), "\"a\u{2019}b\"");
        // a double quote (legal in a branch name) reaches git mangled from Windows PowerShell 5.1 in either form: no command at all
        assert_eq!(windows_command(&[Word::Lit("git"), Word::Lit("branch"), Word::Val("fix\"x")]), None);
        assert_eq!(windows_command(&[Word::Val("a\nb")]), None);
    }

    #[test]
    fn without_a_safe_undo_command_the_result_says_how_to_restore_by_hand() {
        let r = ok_with_undo("deleted branch x".into(), None, || "create branch x at abc".into());
        assert!(r.ok && r.undo.is_none() && r.message.contains("create branch x at abc"), "{}", r.message);
        let r = ok_with_undo("deleted branch x".into(), Some("git branch x abc".into()), || unreachable!());
        assert_eq!((r.message.as_str(), r.undo.as_deref()), ("deleted branch x", Some("git branch x abc")));
    }

    #[test]
    fn the_undo_of_delete_branch_works_in_the_shells_of_this_platform() {
        let (root, repo) = fixture("branch");
        let r = repo.to_str().unwrap();
        let tip = g(&repo, &["rev-parse", "done"]);
        let res = delete_branch(r, "done");
        assert!(res.ok, "{}", res.message);
        let undo = res.undo.unwrap();
        let exists = || !g(&repo, &["branch", "--list", "done"]).is_empty();
        assert!(!exists());
        let failed = failures_in_host_shells(
            &undo,
            &root.join("scratch"),
            &|| {
                if exists() {
                    g(&repo, &["branch", "-D", "done"]);
                }
            },
            &|| exists() && g(&repo, &["rev-parse", "done"]) == tip,
        );
        assert!(failed.is_empty(), "the undo `{undo}` did not restore the branch in: {failed:?}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_path_no_windows_shell_can_quote_gets_no_command_but_the_facts_to_restore_by_hand() {
        // `$` and a backtick are expanded by PowerShell inside double quotes: on Windows no command is written, on Unix `sh` single quotes are exact
        let (root, repo) = fixture("$HOME `x");
        let tip = g(&repo, &["rev-parse", "done"]);
        let res = delete_branch(repo.to_str().unwrap(), "done");
        assert!(res.ok, "{}", res.message);
        if cfg!(windows) {
            assert!(res.undo.is_none(), "{:?}", res.undo);
            assert!(res.message.contains("No undo command can be written safely") && res.message.contains(&tip), "{}", res.message);
        } else {
            let undo = res.undo.unwrap();
            let exists = || !g(&repo, &["branch", "--list", "done"]).is_empty();
            let failed = failures_in_host_shells(
                &undo,
                &root.join("scratch"),
                &|| {
                    if exists() {
                        g(&repo, &["branch", "-D", "done"]);
                    }
                },
                &|| exists() && g(&repo, &["rev-parse", "done"]) == tip,
            );
            assert!(failed.is_empty(), "the undo `{undo}` did not restore the branch in: {failed:?}");
        }
        let _ = std::fs::remove_dir_all(root);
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
        // no background maintenance or gc: git can prune a worktree record a test is still building
        for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0")] {
            g(&repo, &["config", k, v]);
        }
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
        // no background maintenance or gc: git can prune a worktree record a test is still building
        for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0")] {
            g(&repo, &["config", k, v]);
        }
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

    fn archived(_: &str) -> Result<crate::archive::RepoInfo, String> {
        Ok(crate::archive::RepoInfo { archived: true, default_branch: None })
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
    fn a_path_no_windows_shell_can_quote_still_tells_how_to_restore_the_backup_by_hand() {
        // `$` in the repository path: on Windows no undo command is written, and the result must still say how to use the bundle
        let fx = fixture("by$hand");
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(res.ok, "{}", res.message);
        if cfg!(windows) {
            assert!(res.undo.is_none(), "{:?}", res.undo);
            assert!(res.message.contains("No undo command can be written safely") && res.message.contains("refs/heads/restored/*"), "{}", res.message);
            assert!(res.message.contains(".bundle"), "the backup path stays in the message: {}", res.message);
        } else {
            assert!(res.undo.is_some() && !res.message.contains("No undo command"), "{}", res.message);
        }
    }

    #[test]
    fn the_undo_command_itself_restores_the_branches_in_the_shells_of_this_platform() {
        // a space and an apostrophe in every path the command names
        let fx = fixture("undo it's");
        let tip = g(&fx.repo, &["rev-parse", "local-only"]);
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(res.ok, "{}", res.message);
        let undo = res.undo.unwrap();
        let restored = || g(&fx.repo, &["for-each-ref", "--format=%(objectname)", "refs/heads/restored/local-only"]);
        let failed = super::undo_tests::failures_in_host_shells(
            &undo,
            &fx.root.join("scratch"),
            &|| {
                for r in g(&fx.repo, &["for-each-ref", "--format=%(refname)", "refs/heads/restored"]).lines() {
                    g(&fx.repo, &["update-ref", "-d", r]);
                }
            },
            &|| restored() == tip,
        );
        assert!(failed.is_empty(), "the undo `{undo}` did not restore the branches in: {failed:?}");
    }

    #[test]
    fn refuses_unless_github_says_archived_and_changes_nothing() {
        let cases: Vec<(&str, Result<bool, String>)> =
            vec![("not archived", Ok(false)), ("gh unavailable", Err("gh not found".into())), ("gh not understood", Err("unexpected output from gh".into()))];
        for (why, answer) in cases {
            let fx = fixture("notarch");
            let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &|_| answer.clone().map(|archived| crate::archive::RepoInfo { archived, default_branch: None }));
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
        assert!(!res.ok && res.message.contains("untracked file"), "{}", res.message);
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
            assert!(!dir.exists(), "a refused path must not be created: {}", dir.display());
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
        assert!(res.message.contains("Removed 1 missing worktree record(s)"), "{}", res.message);
        assert!(!fx.branch_exists("gone-wt"));
    }

    #[test]
    fn repositories_with_the_same_folder_name_never_overwrite_each_others_backup() {
        let (a, b) = (fixture("same-a"), fixture("same-b"));
        assert_eq!(a.repo.file_name(), b.repo.file_name(), "same folder name, different places");
        let shared = a.backups.clone();
        assert!(archived_backup_cleanup_with(a.r(), shared.to_str().unwrap(), true, true, &archived).ok);
        assert!(archived_backup_cleanup_with(b.r(), shared.to_str().unwrap(), true, true, &archived).ok);
        assert_eq!(a.bundles().len(), 2, "both repositories keep their own bundle");
    }

    #[test]
    fn a_detached_worktree_whose_commits_no_branch_holds_is_refused_but_one_already_on_a_branch_is_fine() {
        let fx = fixture("detached");
        let d = fx.root.join("detached");
        g(&fx.repo, &["worktree", "add", "-q", "--detach", d.to_str().unwrap(), "main"]);
        commit(&d, "only-here.txt", "x\n", "commit on a detached HEAD");
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(!res.ok && res.message.contains("no local branch contains"), "{}", res.message);
        assert!(fx.branch_exists("local-only") && fx.wt.exists() && d.exists() && fx.bundles().is_empty(), "nothing may change");

        // the same worktree, detached at a commit a branch already holds, loses nothing
        g(&d, &["checkout", "-q", "--detach", "main"]);
        g(&d, &["reset", "-q", "--hard", "main"]);
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(res.ok, "{}", res.message);
        assert!(!d.exists());
    }

    #[test]
    fn two_worktrees_with_the_same_folder_name_each_keep_their_own_patch() {
        let fx = fixture("patchnames");
        let other = fx.root.join("other").join("wt");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        g(&fx.repo, &["worktree", "add", "-q", "-b", "wt-two", other.to_str().unwrap(), "main"]);
        std::fs::write(other.join("a.txt"), "the OTHER worktree's edit\n").unwrap();
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(res.ok, "{}", res.message);
        let patches: Vec<String> = std::fs::read_dir(&fx.backups)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "patch"))
            .map(|p| std::fs::read_to_string(p).unwrap())
            .collect();
        assert_eq!(patches.len(), 2, "one patch per worktree");
        assert!(patches.iter().any(|p| p.contains("edited in the worktree")) && patches.iter().any(|p| p.contains("the OTHER worktree")));
    }

    #[test]
    fn an_ignored_file_in_a_worktree_with_tracked_edits_refuses_everything() {
        let fx = fixture("ignored");
        // the snapshot classes this worktree NEEDS COMMIT and does not list its ignored files; the action must still look
        std::fs::write(fx.repo.join(".git").join("info").join("exclude"), ".env\n").unwrap();
        std::fs::write(fx.wt.join(".env"), "SECRET=1\n").unwrap();
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(!res.ok && res.message.contains("ignored files"), "{}", res.message);
        assert!(fx.wt.join(".env").exists() && fx.branch_exists("local-only") && fx.bundles().is_empty(), "nothing may change");
    }

    #[test]
    fn a_worktree_edited_after_the_backup_is_not_removed() {
        let fx = fixture("recheck");
        let snap = git::snapshot(fx.r()).unwrap();
        let mut w = snap.worktrees.iter().find(|w| !w.is_main).unwrap().clone();
        w.head = g(&fx.wt, &["rev-parse", "HEAD"]); // the plan resolves a full id; a snapshot value is abbreviated
        let saved = git::run_bytes(&w.path, &["diff", "HEAD", "--binary"], Duration::from_secs(60)).unwrap();
        assert!(recheck_worktree(fx.r(), &w, &saved, true).is_ok(), "unchanged since the backup");

        std::fs::write(fx.wt.join("a.txt"), "edited AFTER the backup\n").unwrap();
        let e = recheck_worktree(fx.r(), &w, &saved, true).unwrap_err();
        assert!(e.contains("differ"), "{e}");

        std::fs::write(fx.wt.join("a.txt"), "edited in the worktree\n").unwrap();
        std::fs::write(fx.wt.join("new.txt"), "appeared\n").unwrap();
        let e = recheck_worktree(fx.r(), &w, &saved, true).unwrap_err();
        assert!(e.contains("untracked"), "{e}");
    }

    #[test]
    fn write_new_never_overwrites_and_never_follows_a_symlink() {
        let fx = fixture("writenew");
        std::fs::create_dir_all(&fx.backups).unwrap();
        let f = fx.backups.join("exists.bundle");
        write_new(f.to_str().unwrap(), b"first").unwrap();
        assert!(write_new(f.to_str().unwrap(), b"second").is_err(), "an existing file is never overwritten");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "first");

        #[cfg(unix)]
        {
            let target = fx.root.join("outside.txt");
            let link = fx.backups.join("planted.bundle");
            std::os::unix::fs::symlink(&target, &link).unwrap(); // dangling: its target does not exist
            assert!(write_new(link.to_str().unwrap(), b"x").is_err(), "a dangling symlink is not written through");
            assert!(!target.exists(), "nothing was created at the symlink's target");
        }
        #[cfg(windows)]
        {
            let target = fx.root.join("outside.txt");
            let link = fx.backups.join("planted.bundle");
            // creating symlinks needs a privilege on Windows; without it there is nothing to test, so skip
            if std::os::windows::fs::symlink_file(&target, &link).is_ok() {
                assert!(write_new(link.to_str().unwrap(), b"x").is_err(), "a dangling symlink is not written through");
                assert!(!target.exists(), "nothing was created at the symlink's target");
            }
        }
    }

    #[test]
    fn a_branch_that_moved_or_is_checked_out_is_not_deleted_and_an_unmoved_one_is() {
        let fx = fixture("atomic");
        let tip = g(&fx.repo, &["rev-parse", "local-only"]);
        // a wrong expected tip changes nothing
        assert!(delete_branch_at(fx.r(), "local-only", "ffffffffffffffffffffffffffffffffffffffff").is_err());
        assert!(fx.branch_exists("local-only"));
        // checked out in a worktree: refused
        let e = delete_branch_at(fx.r(), "wt-branch", &g(&fx.repo, &["rev-parse", "wt-branch"])).unwrap_err();
        assert!(e.contains("checked out"), "{e}");
        assert!(fx.branch_exists("wt-branch"));
        // exact tip, free: deleted
        delete_branch_at(fx.r(), "local-only", &tip).unwrap();
        assert!(!fx.branch_exists("local-only"));
    }

    #[test]
    fn submodules_refuse_the_whole_operation() {
        let fx = fixture("submodules");
        // a gitlink (mode 160000) with no .gitmodules file at all: the old check would have missed this
        g(&fx.repo, &["checkout", "-q", "local-only"]);
        let main_sha = g(&fx.repo, &["rev-parse", "main"]);
        g(&fx.repo, &["update-index", "--add", "--cacheinfo", &format!("160000,{main_sha},nested")]);
        g(&fx.repo, &["commit", "-q", "-m", "add a gitlink"]);
        g(&fx.repo, &["checkout", "-q", "main"]);
        assert!(!has_gitlinks(fx.r(), "main").unwrap() && has_gitlinks(fx.r(), "local-only").unwrap());
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(!res.ok && res.message.contains("submodule"), "{}", res.message);
        assert!(fx.branch_exists("local-only") && fx.wt.exists() && fx.bundles().is_empty(), "nothing may change");
    }

    #[test]
    fn a_stale_detached_worktree_is_checked_before_it_is_pruned() {
        let fx = fixture("staledetached");
        let d = fx.root.join("staled");
        g(&fx.repo, &["worktree", "add", "-q", "--detach", d.to_str().unwrap(), "main"]);
        commit(&d, "only-here.txt", "x\n", "commit on a detached HEAD");
        std::fs::remove_dir_all(&d).unwrap();
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(!res.ok && res.message.contains("no local branch contains"), "{}", res.message);
        assert!(g(&fx.repo, &["worktree", "list"]).contains("staled"), "the record must not be pruned");
        assert!(fx.branch_exists("local-only") && fx.bundles().is_empty());
    }

    #[test]
    fn the_backup_may_not_go_under_a_missing_worktree() {
        let fx = fixture("stalepath");
        let gone = fx.root.join("gone");
        g(&fx.repo, &["worktree", "add", "-q", "-b", "gone-wt", gone.to_str().unwrap(), "main"]);
        std::fs::remove_dir_all(&gone).unwrap();
        let target = gone.join("backups");
        let res = archived_backup_cleanup_with(fx.r(), target.to_str().unwrap(), true, true, &archived);
        assert!(!res.ok && res.message.contains("outside the repository"), "{}", res.message);
        assert!(!gone.exists(), "a refused path must not be created");
        assert!(fx.branch_exists("local-only") && fx.branch_exists("gone-wt"));
    }

    #[test]
    fn a_stale_worktree_under_a_missing_parent_is_not_pruned() {
        let fx = fixture("unmounted");
        let parent = fx.root.join("drive");
        std::fs::create_dir_all(&parent).unwrap();
        g(&fx.repo, &["worktree", "add", "-q", "-b", "on-drive", parent.join("wt").to_str().unwrap(), "main"]);
        std::fs::remove_dir_all(&parent).unwrap(); // the whole "drive" is gone, as if unmounted
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(!res.ok && res.message.contains("unmounted"), "{}", res.message);
        assert!(g(&fx.repo, &["worktree", "list"]).contains("on-drive") && fx.bundles().is_empty());
    }

    #[test]
    fn the_saved_patch_is_checked_on_disk_before_a_forced_removal() {
        let fx = fixture("patchcheck");
        std::fs::create_dir_all(&fx.backups).unwrap();
        let f = fx.backups.join("p.patch");
        write_new(f.to_str().unwrap(), b"diff").unwrap();
        assert!(verify_patch(f.to_str().unwrap(), b"diff").is_ok());
        std::fs::write(&f, b"tampered").unwrap();
        assert!(verify_patch(f.to_str().unwrap(), b"diff").is_err(), "changed content");
        std::fs::remove_file(&f).unwrap();
        assert!(verify_patch(f.to_str().unwrap(), b"diff").is_err(), "gone");
    }

    #[test]
    fn publishing_never_replaces_an_existing_name_and_leaves_no_private_folder_behind() {
        let fx = fixture("publish");
        std::fs::create_dir_all(&fx.backups).unwrap();
        let (src, dst) = (fx.backups.join("src.bundle"), fx.backups.join("dst.bundle"));
        std::fs::write(&src, b"new").unwrap();
        publish_new(src.to_str().unwrap(), dst.to_str().unwrap()).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"new");
        std::fs::remove_file(&src).unwrap(); // not a rewrite in place: dst is a hard link to the same file
        std::fs::write(&src, b"newer").unwrap();
        assert!(publish_new(src.to_str().unwrap(), dst.to_str().unwrap()).is_err(), "an existing name is never replaced");
        assert_eq!(std::fs::read(&dst).unwrap(), b"new");

        let ok = fixture("publish-run");
        assert!(archived_backup_cleanup_with(ok.r(), ok.b(), true, true, &archived).ok);
        let leftovers: Vec<_> = std::fs::read_dir(&ok.backups).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with('.')).collect();
        assert!(leftovers.is_empty(), "the private staging folder is removed");
    }

    #[test]
    fn a_renamed_file_whose_old_name_starts_with_u_is_not_mistaken_for_a_conflict() {
        let fx = fixture("rename");
        commit(&fx.wt, "Utils.txt", "x\n", "add Utils.txt");
        g(&fx.wt, &["mv", "Utils.txt", "moved.txt"]); // staged rename: `R  moved.txt\0Utils.txt\0`
        let problems = fresh_problems(fx.wt.to_str().unwrap(), true);
        assert!(!problems.iter().any(|p| p.contains("conflict")), "{problems:?}");
    }

    #[test]
    fn shallow_and_partial_repositories_are_refused() {
        let fx = fixture("shallow");
        let main_sha = g(&fx.repo, &["rev-parse", "main"]);
        std::fs::write(fx.repo.join(".git").join("shallow"), format!("{main_sha}\n")).unwrap();
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(!res.ok && res.message.contains("shallow"), "{}", res.message);
        std::fs::remove_file(fx.repo.join(".git").join("shallow")).unwrap();
        g(&fx.repo, &["config", "remote.origin.promisor", "true"]);
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(!res.ok && res.message.contains("partial"), "{}", res.message);
        assert!(fx.branch_exists("local-only") && fx.wt.exists() && fx.bundles().is_empty(), "nothing may change");
    }

    #[test]
    fn a_configured_external_diff_cannot_corrupt_the_saved_patch() {
        let fx = fixture("extdiff");
        g(&fx.repo, &["config", "diff.external", "/definitely/not/a/program"]);
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(res.ok, "{}", res.message);
        let patch = std::fs::read_dir(&fx.backups).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "patch")).unwrap();
        assert!(std::fs::read_to_string(patch).unwrap().contains("edited in the worktree"));
    }

    #[test]
    fn status_show_untracked_files_no_does_not_hide_an_untracked_file() {
        let fx = fixture("showuntracked");
        g(&fx.repo, &["config", "status.showUntrackedFiles", "no"]);
        std::fs::write(fx.wt.join("scratch.txt"), "not in any commit\n").unwrap();
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(!res.ok && res.message.contains("untracked file"), "{}", res.message);
        assert!(fx.wt.join("scratch.txt").exists() && fx.bundles().is_empty());
    }

    #[test]
    fn regenerable_build_output_is_the_one_ignored_thing_that_does_not_block() {
        // the same exception remove_worktree makes: node_modules, target and similar are rebuilt, not restored
        let fx = fixture("regen");
        std::fs::write(fx.repo.join(".git").join("info").join("exclude"), "node_modules/\n").unwrap();
        std::fs::create_dir_all(fx.wt.join("node_modules")).unwrap();
        std::fs::write(fx.wt.join("node_modules").join("x.js"), "1\n").unwrap();
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(res.ok, "{}", res.message);
        assert!(!fx.wt.exists());
    }

    /// Make `link` a symlink (Unix) or junction (Windows) to the folder `target`; false if it could not be made.
    fn make_dir_link(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(target, link).is_ok();
        #[cfg(windows)]
        let made = Command::new("cmd").args(["/C", "mklink", "/J", link.to_str().unwrap(), target.to_str().unwrap()]).output().map(|o| o.status.success()).unwrap_or(false);
        made
    }

    #[test]
    fn a_worktree_folder_that_is_a_symlink_or_junction_refuses_the_whole_operation() {
        let fx = fixture("wtlink");
        // the registered worktree path now leads, through a link, to the real folder; git still accepts it as the worktree
        let real = fx.root.join("wt-real");
        std::fs::rename(&fx.wt, &real).unwrap();
        assert!(make_dir_link(&real, &fx.wt), "the test could not create a symlink or junction");
        assert!(!g(&fx.wt, &["rev-parse", "HEAD"]).is_empty(), "git must still see a worktree through the link");
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(!res.ok && res.undo.is_none() && res.message.contains("symlink or junction"), "{}", res.message);
        assert_eq!(std::fs::read_to_string(real.join("a.txt")).unwrap(), "edited in the worktree\n", "the folder behind the link is untouched");
        assert!(fx.branch_exists("local-only") && fx.branch_exists("wt-branch") && fx.bundles().is_empty(), "nothing may change");
        assert!(git::is_link(&fx.wt), "the link itself is left in place");
    }

    #[test]
    fn a_worktree_folder_that_cannot_be_looked_at_is_refused_not_taken_for_a_plain_folder() {
        use std::io::{Error, ErrorKind};
        let denied = |_: &Path| -> std::io::Result<bool> { Err(Error::new(ErrorKind::PermissionDenied, "denied")) };
        let err = not_a_link_by("/x/wt", &denied).unwrap_err();
        assert!(err.contains("could not check"), "{err}");
        // a folder that is simply not there is left to the missing-worktree handling
        let gone = |_: &Path| -> std::io::Result<bool> { Err(Error::from(ErrorKind::NotFound)) };
        assert!(not_a_link_by("/x/wt", &gone).is_ok());
        assert!(not_a_link_by("/x/wt", &|_: &Path| Ok(false)).is_ok());
        assert!(not_a_link_by("/x/wt", &|_: &Path| Ok(true)).is_err());
        // the probe sees the name without a trailing separator, so a link is not followed
        let seen = std::cell::RefCell::new(PathBuf::new());
        let spy = |p: &Path| -> std::io::Result<bool> {
            *seen.borrow_mut() = p.to_path_buf();
            Ok(false)
        };
        not_a_link_by("/x/wt/", &spy).unwrap();
        assert_eq!(*seen.borrow(), PathBuf::from("/x/wt"));
    }

    #[test]
    fn a_worktree_replaced_by_a_link_after_planning_is_not_removed() {
        let fx = fixture("wtlink-late");
        let w = git::snapshot_unfiltered(fx.r()).unwrap().worktrees.into_iter().find(|w| !w.is_main).unwrap();
        let mut planned = w.clone();
        planned.head = g(&fx.wt, &["rev-parse", "HEAD"]);
        let diff = run_unfiltered(&w.path, &DIFF_ARGS, Duration::from_secs(60)).unwrap();
        let real = fx.root.join("wt-real");
        std::fs::rename(&fx.wt, &real).unwrap();
        assert!(make_dir_link(&real, &fx.wt), "the test could not create a symlink or junction");
        let err = recheck_worktree(fx.r(), &planned, &diff, true).unwrap_err();
        assert!(err.contains("symlink or junction"), "{err}");
        assert!(real.join("a.txt").exists());
    }

    #[test]
    fn a_dangling_symlink_in_the_backup_path_is_refused_not_followed() {
        let fx = fixture("dangling");
        std::fs::create_dir_all(&fx.root).unwrap();
        let link = fx.root.join("link");
        let target = fx.repo.join("inside-repo"); // the link will dangle and point into the repository
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&target, &link).is_ok();
        #[cfg(windows)]
        let made = {
            // a directory junction needs no privilege; it must have a target when made, which is removed again to make it dangle
            std::fs::create_dir_all(&target).unwrap();
            let ok = Command::new("cmd").args(["/C", "mklink", "/J", link.to_str().unwrap(), target.to_str().unwrap()]).output().map(|o| o.status.success()).unwrap_or(false);
            std::fs::remove_dir_all(&target).unwrap();
            ok
        };
        assert!(made, "the test could not create a symlink or junction");
        let res = archived_backup_cleanup_with(fx.r(), link.join("backups").to_str().unwrap(), true, true, &archived);
        assert!(!res.ok && res.message.contains("cannot be resolved"), "{}", res.message);
        assert!(!target.exists(), "nothing may be created through the link");
        assert!(fx.branch_exists("local-only") && fx.wt.exists());
    }

    #[test]
    fn a_prunable_record_whose_folder_still_exists_is_refused() {
        let fx = fixture("prunable-present");
        // the worktree's own `.git` link file is gone: git calls the record prunable while the folder, and its edits, are still there
        std::fs::remove_file(fx.wt.join(".git")).unwrap();
        let snap = git::snapshot(fx.r()).unwrap();
        assert!(
            snap.worktrees.iter().any(|w| !w.is_main && w.prunable.is_some() && Path::new(&w.path).exists()),
            "the scenario was not built: {:?}",
            snap.worktrees.iter().map(|w| (&w.path, &w.prunable, w.missing)).collect::<Vec<_>>()
        );
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(!res.ok && res.message.contains("prunable"), "{}", res.message);
        assert!(fx.branch_exists("local-only") && fx.bundles().is_empty());
    }

    #[test]
    fn a_stale_origin_head_cannot_leave_the_real_default_branch_deletable() {
        let fx = fixture("stalehead");
        g(&fx.repo, &["branch", "old"]);
        g(&fx.repo, &["update-ref", "refs/remotes/origin/old", "main"]);
        g(&fx.repo, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/old"]);
        g(&fx.repo, &["branch", "-D", "old"]); // the local branch origin/HEAD names is gone
        g(&fx.repo, &["checkout", "-q", "--detach", "main"]); // and main is not "current" either
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(!res.ok && res.message.contains("default branch"), "{}", res.message);
        assert!(fx.branch_exists("main") && fx.branch_exists("local-only") && fx.bundles().is_empty());
    }

    #[test]
    fn a_filter_that_applies_refuses_and_never_runs_and_one_that_does_not_apply_is_ignored() {
        let fx = fixture("filter-off");
        let marker = fx.root.join("filter-ran").to_string_lossy().replace('\\', "/");
        g(&fx.repo, &["config", "filter.x.clean", &format!("touch {marker}; cat")]);
        g(&fx.repo, &["config", "filter.x.required", "true"]);
        // configured but referred to by no attributes: Git for Windows enables LFS machine-wide, which must not block everything
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(res.ok, "{}", res.message);
        assert!(!Path::new(&marker).exists(), "an unused filter ran");

        let fx = fixture("filter-used");
        let marker = fx.root.join("filter-ran").to_string_lossy().replace('\\', "/");
        g(&fx.repo, &["config", "filter.x.clean", &format!("touch {marker}; cat")]);
        g(&fx.repo, &["config", "filter.x.required", "true"]);
        std::fs::write(fx.repo.join(".git").join("info").join("attributes"), "*.txt filter=x\n").unwrap();
        let _ = g(&fx.wt, &["diff", "HEAD"]);
        assert!(Path::new(&marker).exists(), "the scenario is not built: plain git did not run the filter");
        std::fs::remove_file(&marker).unwrap();
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(!res.ok && res.message.contains("filter"), "{}", res.message);
        assert!(!Path::new(&marker).exists(), "a configured filter ran during the refused backup");
        assert!(fx.branch_exists("local-only") && fx.wt.exists() && fx.bundles().is_empty(), "nothing may change");
    }

    #[test]
    fn only_the_planned_stale_records_are_removed() {
        let fx = fixture("lateprune");
        let planned = fx.root.join("planned-wt");
        let late = fx.root.join("late-wt");
        g(&fx.repo, &["worktree", "add", "-q", "--detach", planned.to_str().unwrap()]);
        g(&fx.repo, &["worktree", "add", "-q", "--detach", late.to_str().unwrap()]);
        std::fs::remove_dir_all(&planned).unwrap();
        std::fs::remove_dir_all(&late).unwrap(); // stale as well, but the plan never knew about it
        let head = g(&fx.repo, &["rev-parse", "HEAD"]).trim().to_string();
        let listed = |what: &str| g(&fx.repo, &["worktree", "list", "--porcelain"]).contains(what);
        let (removed, _, notes) = remove_planned_stale_records(fx.r(), &[(planned.to_str().unwrap().replace('\\', "/"), head.clone())]).unwrap();
        assert_eq!((removed, notes.len()), (1, 0), "{notes:?}");
        assert!(!listed("planned-wt"), "the planned record is gone");
        assert!(listed("late-wt"), "an unplanned stale record must survive");
        // the right path with another HEAD is a different record
        let (removed, _, notes) = remove_planned_stale_records(fx.r(), &[(late.to_str().unwrap().replace('\\', "/"), "0".repeat(40))]).unwrap();
        assert_eq!(removed, 0);
        assert!(notes.iter().any(|n| n.contains("another commit")), "{notes:?}");
        assert!(listed("late-wt"));
    }

    /// The admin folder of the record git keeps for the worktree whose folder name is `name`.
    fn admin_dir(fx: &Fx, name: &str) -> PathBuf {
        let common = g(&fx.repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"]);
        PathBuf::from(common).join("worktrees").join(name)
    }

    #[test]
    fn a_planned_stale_record_whose_gitdir_is_relative_is_removed() {
        let fx = fixture("relgitdir");
        let gone = fx.root.join("rel-wt");
        g(&fx.repo, &["worktree", "add", "-q", "--detach", gone.to_str().unwrap()]);
        // what `worktree.useRelativePaths` writes, made by hand so the test does not depend on the git version: the path relative to
        // the record's own folder (<repo>/.git/worktrees/rel-wt -> <root>/rel-wt/.git)
        std::fs::write(admin_dir(&fx, "rel-wt").join("gitdir"), "../../../../rel-wt/.git\n").unwrap();
        std::fs::remove_dir_all(&gone).unwrap();
        let head = g(&fx.repo, &["rev-parse", "HEAD"]);
        let (removed, _, notes) = remove_planned_stale_records(fx.r(), &[(gone.to_str().unwrap().replace('\\', "/"), head)]).unwrap();
        assert_eq!((removed, notes.len()), (1, 0), "{notes:?}");
        assert!(!admin_dir(&fx, "rel-wt").exists(), "the planned record with a relative gitdir is gone");
    }

    #[test]
    fn the_message_says_how_many_stale_records_were_really_removed() {
        // two stale records; the lookup GitHub is asked through right before the removals locks one of them, so only one can go
        let fx = fixture("stalecount");
        for name in ["gone-a", "gone-b"] {
            g(&fx.repo, &["worktree", "add", "-q", "-b", name, fx.root.join(name).to_str().unwrap(), "main"]);
            std::fs::remove_dir_all(fx.root.join(name)).unwrap();
        }
        let lock_b = admin_dir(&fx, "gone-b").join("locked");
        let calls = std::cell::Cell::new(0);
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &|r| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                std::fs::write(&lock_b, "locked after planning\n").unwrap();
            }
            archived(r)
        });
        assert!(!res.ok, "{}", res.message);
        assert!(res.message.contains("Removed 1 of 2 missing worktree record(s)"), "{}", res.message);
        assert!(!res.message.contains("were pruned"), "it claims more than happened: {}", res.message);
        assert!(res.message.contains("was locked after planning"), "{}", res.message);

        // nothing removed: say so, never "pruned"
        let fx = fixture("stalenone");
        g(&fx.repo, &["worktree", "add", "-q", "-b", "gone-c", fx.root.join("gone-c").to_str().unwrap(), "main"]);
        std::fs::remove_dir_all(fx.root.join("gone-c")).unwrap();
        let lock_c = admin_dir(&fx, "gone-c").join("locked");
        let calls = std::cell::Cell::new(0);
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &|r| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                std::fs::write(&lock_c, "locked after planning\n").unwrap();
            }
            archived(r)
        });
        assert!(!res.ok, "{}", res.message);
        assert!(res.message.contains("None of the 1 missing worktree record(s) was removed"), "{}", res.message);
        assert!(!res.message.contains("were pruned"), "{}", res.message);
    }

    #[test]
    fn the_stale_record_summary_only_claims_what_happened() {
        assert!(stale_records_summary(2, &Ok((2, 0))).starts_with("Removed 2 missing worktree record(s)"));
        assert!(stale_records_summary(3, &Ok((1, 0))).starts_with("Removed 1 of 3 missing worktree record(s)"));
        assert!(stale_records_summary(1, &Ok((0, 0))).starts_with("None of the 1 missing worktree record(s) was removed"));
        let skipped = stale_records_summary(2, &Err("boom".into()));
        assert!(skipped.contains("were not removed") && !skipped.contains("Removed 2"), "{skipped}");
        assert!(stale_records_summary(3, &Ok((2, 1))).starts_with("Removed 2 missing worktree record(s) (1 had already been removed by git itself)"));
        assert!(stale_records_summary(2, &Ok((0, 2))).starts_with("The 2 missing worktree record(s) had already been removed by git itself"));
    }

    #[test]
    fn a_record_git_already_pruned_is_not_a_failure_and_two_records_for_one_path_are_both_kept() {
        let fx = fixture("gonedup");
        let head = g(&fx.repo, &["rev-parse", "HEAD"]);
        let a = fx.root.join("pruned-wt");
        g(&fx.repo, &["worktree", "add", "-q", "--detach", a.to_str().unwrap()]);
        std::fs::remove_dir_all(&a).unwrap();
        g(&fx.repo, &["worktree", "prune"]); // as an auto-gc in another git command could do after planning
        let (removed, gone, notes) = remove_planned_stale_records(fx.r(), &[(a.to_str().unwrap().replace('\\', "/"), head.clone())]).unwrap();
        assert_eq!((removed, gone, notes.len()), (0, 1, 0), "{notes:?}");

        // the same worktree claimed by two records: neither the folder listing order nor anything else picks one, both stay
        let b = fx.root.join("dup-wt");
        g(&fx.repo, &["worktree", "add", "-q", "--detach", b.to_str().unwrap()]);
        std::fs::remove_dir_all(&b).unwrap();
        let (src, copy) = (admin_dir(&fx, "dup-wt"), admin_dir(&fx, "dup-wt-copy"));
        std::fs::create_dir_all(&copy).unwrap();
        for f in ["gitdir", "HEAD", "commondir"] {
            std::fs::copy(src.join(f), copy.join(f)).unwrap();
        }
        let (removed, _, notes) = remove_planned_stale_records(fx.r(), &[(b.to_str().unwrap().replace('\\', "/"), head)]).unwrap();
        assert_eq!(removed, 0);
        assert!(notes.iter().any(|n| n.contains("more than one")), "{notes:?}");
        assert!(src.exists() && copy.exists());
    }

    #[test]
    fn a_record_gitdir_is_resolved_like_git_does_or_not_at_all() {
        let admin = std::env::temp_dir().join("r").join(".git").join("worktrees").join("w");
        let root = std::env::temp_dir().to_string_lossy().replace('\\', "/");
        let got = |s: &str| record_worktree_path(&admin, s).map(|p| p.replace('\\', "/"));
        assert_eq!(got("../../../../w2/.git\n"), Some(format!("{}/w2", root.trim_end_matches('/'))));
        assert_eq!(got("./../../../../w2/.git"), Some(format!("{}/w2", root.trim_end_matches('/'))));
        let abs = std::env::temp_dir().join("abs-wt").join(".git");
        assert_eq!(got(abs.to_str().unwrap()), Some(abs.parent().unwrap().to_string_lossy().replace('\\', "/")));
        assert_eq!(got(""), None);
        assert_eq!(got(&"../".repeat(64)), None, "climbing above the root is not a path");
        if cfg!(windows) {
            assert_eq!(got("/rooted/w/.git"), None, "a path rooted on an unknown drive");
            assert_eq!(got("C:w/.git"), None, "a path relative to a drive's current folder");
        }
    }

    #[test]
    fn a_planned_stale_record_that_cannot_be_matched_is_kept_and_reported() {
        let fx = fixture("unmatched");
        let gone = fx.root.join("odd-wt");
        g(&fx.repo, &["worktree", "add", "-q", "--detach", gone.to_str().unwrap()]);
        std::fs::remove_dir_all(&gone).unwrap();
        // its pointer back to the worktree is unreadable, so nothing can say which worktree the record belongs to
        std::fs::remove_file(admin_dir(&fx, "odd-wt").join("gitdir")).unwrap();
        let head = g(&fx.repo, &["rev-parse", "HEAD"]);
        let path = gone.to_str().unwrap().replace('\\', "/");
        let (removed, _, notes) = remove_planned_stale_records(fx.r(), &[(path.clone(), head)]).unwrap();
        assert_eq!(removed, 0);
        assert!(notes.iter().any(|n| n.contains(&path)), "the record that was left must be reported: {notes:?}");
        assert!(admin_dir(&fx, "odd-wt").exists(), "a record that cannot be matched is never removed");
    }

    #[test]
    fn a_stale_worktree_made_with_relative_paths_is_pruned_by_the_whole_cleanup() {
        let fx = fixture("relfull");
        let gone = fx.root.join("relgone");
        g(&fx.repo, &["-c", "worktree.useRelativePaths=true", "worktree", "add", "-q", "-b", "relgone-wt", gone.to_str().unwrap(), "main"]);
        std::fs::remove_dir_all(&gone).unwrap();
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(res.ok, "{}", res.message);
        assert!(!g(&fx.repo, &["worktree", "list"]).contains("relgone"), "stale record pruned: {}", res.message);
    }

    #[test]
    fn edits_hidden_by_skip_worktree_or_assume_unchanged_refuse_the_whole_operation() {
        for flag in ["--skip-worktree", "--assume-unchanged"] {
            let fx = fixture("hiddenedits");
            g(&fx.wt, &["update-index", flag, "a.txt"]); // a.txt was edited: git no longer reports it
            let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
            assert!(!res.ok && res.message.contains("skip-worktree"), "{flag}: {}", res.message);
            assert!(fx.branch_exists("local-only") && fx.wt.exists() && fx.bundles().is_empty(), "{flag}: nothing may change");
        }
    }

    #[test]
    fn a_branch_whose_history_once_had_a_submodule_is_refused_with_or_without_gitmodules() {
        let fx = fixture("historysub");
        let id = g(&fx.repo, &["rev-parse", "main"]);
        g(&fx.repo, &["checkout", "-q", "local-only"]);
        // a gitlink with no .gitmodules file at all, added and then removed again
        g(&fx.repo, &["update-index", "--add", "--cacheinfo", &format!("160000,{},sub", id.trim())]);
        g(&fx.repo, &["commit", "-q", "-m", "add a gitlink"]);
        g(&fx.repo, &["rm", "-q", "--cached", "sub"]);
        g(&fx.repo, &["commit", "-q", "-m", "remove it again"]);
        g(&fx.repo, &["checkout", "-q", "main"]);
        assert!(!has_gitlinks(fx.r(), "local-only").unwrap(), "the tip has no gitlink: only the history does");
        // colour settings must not put escape codes in front of the modes being looked at
        for k in ["color.ui", "color.diff"] {
            g(&fx.repo, &["config", k, "always"]);
        }
        assert!(history_has_submodules(fx.r(), &[g(&fx.repo, &["rev-parse", "local-only"]).trim().to_string()]).unwrap());
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(!res.ok && res.message.contains("history"), "{}", res.message);
        assert!(fx.branch_exists("local-only") && fx.bundles().is_empty());
    }

    #[test]
    fn config_keys_reads_every_level_and_the_partial_clone_keys_are_recognised() {
        let fx = fixture("configkeys");
        g(&fx.repo, &["config", "extensions.partialClone", "origin"]);
        let keys = config_keys(fx.r()).unwrap();
        assert!(keys.iter().any(|k| k == "extensions.partialclone"), "{keys:?}");
        assert_eq!(incomplete_history(fx.r(), &keys).unwrap(), Some("a partial clone"));
        assert_eq!(incomplete_history(fx.r(), &[]).unwrap(), None);
    }

    #[test]
    fn checked_out_anywhere_sees_a_worktree_on_a_branch_even_after_the_ref_is_gone() {
        let fx = fixture("coa");
        let w2 = fx.root.join("coa-wt");
        g(&fx.repo, &["worktree", "add", "-q", "-b", "coa-branch", w2.to_str().unwrap(), "main"]);
        assert!(checked_out_anywhere(fx.r(), "refs/heads/coa-branch"));
        assert!(!checked_out_anywhere(fx.r(), "refs/heads/local-only"));
        // the ref is deleted from under the worktree, as update-ref -d allows; the worktree list still names it
        g(&fx.repo, &["update-ref", "-d", "refs/heads/coa-branch"]);
        assert!(checked_out_anywhere(fx.r(), "refs/heads/coa-branch"));
    }

    #[test]
    fn only_the_archive_snapshot_switches_filters_off() {
        // "a=b" is a name a `-c key=value` override would split at the first '=' and so miss: the override must hold for any name
        for (i, name) in ["x", "a=b"].iter().enumerate() {
            let fx = fixture(&format!("snapfilter{i}"));
            let marker = fx.root.join("snap-filter-ran").to_string_lossy().replace('\\', "/");
            g(&fx.repo, &["config", &format!("filter.{name}.clean"), &format!("touch {marker}; cat")]);
            std::fs::write(fx.repo.join(".git").join("info").join("attributes"), format!("*.txt filter={name}\n")).unwrap();
            // git only runs a clean filter when it must compare content: same size as the index entry, newer mtime
            g(&fx.wt, &["add", "a.txt"]);
            let _ = std::fs::remove_file(&marker);
            std::thread::sleep(std::time::Duration::from_millis(1100));
            std::fs::write(fx.wt.join("a.txt"), "EDITED in the worktree\n").unwrap();
            git::snapshot_unfiltered(fx.r()).unwrap();
            assert!(!Path::new(&marker).exists(), "the archive snapshot ran the filter named {name}");
            let _ = run_unfiltered(fx.wt.to_str().unwrap(), &["status", "--porcelain=v1"], Duration::from_secs(60)).unwrap();
            assert!(!Path::new(&marker).exists(), "an unfiltered status ran the filter named {name}");
            let _ = g(&fx.wt, &["status", "--porcelain"]);
            assert!(Path::new(&marker).exists(), "scenario not built: plain git status does not run the filter named {name}");
            std::fs::remove_file(&marker).unwrap();
            git::snapshot(fx.r()).unwrap();
            assert!(Path::new(&marker).exists(), "an ordinary snapshot must keep git's normal filter behaviour ({name})");
        }
    }

    #[test]
    fn github_default_branch_is_never_deleted_even_when_origin_head_says_otherwise() {
        let fx = fixture("ghdefault");
        // origin/HEAD says main (the fixture's hint), GitHub says local-only is the default
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &|_| {
            Ok(crate::archive::RepoInfo { archived: true, default_branch: Some("local-only".into()) })
        });
        assert!(res.ok, "{}", res.message);
        assert!(fx.branch_exists("local-only"), "GitHub's default branch was deleted");
    }

    #[test]
    fn a_worktree_that_is_no_longer_the_planned_one_is_not_removed() {
        let fx = fixture("identity");
        let snap = git::snapshot(fx.r()).unwrap();
        let mut w = snap.worktrees.iter().find(|w| !w.is_main).unwrap().clone();
        w.head = g(&fx.wt, &["rev-parse", "HEAD"]);
        let saved = git::run_bytes(&w.path, &["diff", "HEAD", "--binary"], Duration::from_secs(60)).unwrap();
        assert!(recheck_worktree(fx.r(), &w, &saved, true).is_ok());
        let mut other = w.clone();
        other.branch = Some("some-other-branch".into());
        let e = recheck_worktree(fx.r(), &other, &saved, true).unwrap_err();
        assert!(e.contains("no longer the one"), "{e}");
        let mut detached = w.clone();
        detached.detached = true;
        assert!(recheck_worktree(fx.r(), &detached, &saved, true).unwrap_err().contains("no longer the one"));
        g(&fx.repo, &["worktree", "lock", fx.wt.to_str().unwrap()]);
        assert!(recheck_worktree(fx.r(), &w, &saved, true).unwrap_err().contains("locked"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_tracked_file_name_that_is_not_utf8_refuses_the_filter_check() {
        use std::os::unix::ffi::OsStrExt;
        let fx = fixture("nonutf8");
        g(&fx.repo, &["config", "filter.x.clean", "cat"]); // some filter is configured, so the attributes are consulted
        std::fs::write(fx.wt.join(std::ffi::OsStr::from_bytes(b"bad-\xff.txt")), "x\n").unwrap();
        g(&fx.wt, &["add", "--all"]);
        let e = filter_in_use(fx.wt.to_str().unwrap()).unwrap_err();
        assert!(e.contains("UTF-8"), "{e}");
    }

    #[test]
    fn colour_settings_cannot_put_escape_codes_in_the_saved_patch() {
        let fx = fixture("colour");
        g(&fx.repo, &["config", "color.diff", "always"]);
        g(&fx.repo, &["config", "color.ui", "always"]);
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(res.ok, "{}", res.message);
        let patch = std::fs::read_dir(&fx.backups).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "patch")).unwrap();
        let bytes = std::fs::read(patch).unwrap();
        assert!(!bytes.contains(&0x1b), "the patch holds colour escape codes");
    }

    #[cfg(unix)]
    #[test]
    fn backups_are_readable_by_their_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let fx = fixture("perms");
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &archived);
        assert!(res.ok, "{}", res.message);
        let mut seen = 0;
        for e in std::fs::read_dir(&fx.backups).unwrap().flatten() {
            if e.path().extension().is_some_and(|x| x == "bundle" || x == "patch") {
                let mode = e.metadata().unwrap().permissions().mode();
                assert_eq!(mode & 0o077, 0, "{:?} is accessible to others (mode {mode:o})", e.path());
                seen += 1;
            }
        }
        assert_eq!(seen, 2, "a bundle and a patch were expected");
    }

    #[test]
    fn a_github_default_that_changes_during_the_backup_is_still_protected() {
        let fx = fixture("ghchange");
        let calls = std::cell::Cell::new(0);
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &|_| {
            calls.set(calls.get() + 1);
            // the first answer (the planning one) names main; every later one, asked right before a deletion, names local-only
            let d = if calls.get() == 1 { "main" } else { "local-only" };
            Ok(crate::archive::RepoInfo { archived: true, default_branch: Some(d.into()) })
        });
        assert!(fx.branch_exists("local-only"), "a branch GitHub made the default meanwhile was deleted: {}", res.message);
        assert!(res.message.contains("GitHub's default branch"), "{}", res.message);
    }

    #[test]
    fn a_repository_that_stops_being_archived_during_the_backup_keeps_its_branches() {
        let fx = fixture("unarchived");
        let calls = std::cell::Cell::new(0);
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &|_| {
            calls.set(calls.get() + 1);
            Ok(crate::archive::RepoInfo { archived: calls.get() == 1, default_branch: Some("main".into()) })
        });
        assert!(!res.ok && res.message.contains("no longer reports"), "{}", res.message);
        assert!(fx.branch_exists("local-only"), "{}", res.message);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn a_backup_folder_inside_the_repository_is_refused_whatever_its_letter_case() {
        let fx = fixture("casefold");
        let inside = format!("{}/Backups-Inside", fx.r().to_uppercase());
        let res = archived_backup_cleanup_with(fx.r(), &inside, true, true, &archived);
        assert!(!res.ok && res.message.contains("outside the repository"), "{}", res.message);
        assert!(fx.branch_exists("local-only"));
    }

    #[test]
    fn a_finished_backup_file_can_be_flushed() {
        let fx = fixture("syncpath");
        std::fs::create_dir_all(&fx.backups).unwrap();
        let f = fx.backups.join("x.bundle");
        write_new(f.to_str().unwrap(), b"data").unwrap();
        sync_path(f.to_str().unwrap()).unwrap();
        assert!(sync_path(fx.backups.join("missing").to_str().unwrap()).is_err());
    }

    #[test]
    fn a_backup_folder_inside_the_repository_is_refused_when_the_caller_passes_a_subdirectory() {
        let fx = fixture("subdirrepo");
        let sub = fx.repo.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let inside = fx.repo.join("backups-inside");
        let res = archived_backup_cleanup_with(sub.to_str().unwrap(), inside.to_str().unwrap(), true, true, &archived);
        assert!(!res.ok && res.message.contains("outside the repository"), "{}", res.message);
        assert!(fx.branch_exists("local-only"));
    }

    #[test]
    fn a_worktree_on_the_default_branch_is_left_alone() {
        let fx = fixture("defaultwt");
        // the main checkout moves off main, and a linked worktree takes main
        g(&fx.repo, &["checkout", "-q", "-b", "elsewhere"]);
        let dw = fx.root.join("default-wt");
        g(&fx.repo, &["worktree", "add", "-q", dw.to_str().unwrap(), "main"]);
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &|_| {
            Ok(crate::archive::RepoInfo { archived: true, default_branch: Some("main".into()) })
        });
        assert!(dw.exists(), "the worktree holding the default branch was removed: {}", res.message);
        assert!(fx.branch_exists("main"));
    }

    #[test]
    fn exists_strict_tells_gone_from_present() {
        let fx = fixture("existsstrict");
        assert!(exists_strict(fx.r()).unwrap());
        assert!(!exists_strict(fx.root.join("nope").to_str().unwrap()).unwrap());
    }

    #[test]
    fn a_default_that_moves_onto_a_planned_worktree_stops_the_removals() {
        let fx = fixture("defaultmoves");
        let calls = std::cell::Cell::new(0);
        let res = archived_backup_cleanup_with(fx.r(), fx.b(), true, true, &|_| {
            calls.set(calls.get() + 1);
            // planning sees main; the lookup right before the removals says the worktree's branch is now the default
            let d = if calls.get() == 1 { "main" } else { "wt-branch" };
            Ok(crate::archive::RepoInfo { archived: true, default_branch: Some(d.into()) })
        });
        assert!(!res.ok && res.message.contains("now wt-branch"), "{}", res.message);
        assert!(fx.wt.exists(), "the worktree was removed");
    }
}
