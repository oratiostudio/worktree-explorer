//! Safety tests: the destructive actions must refuse anything that could lose work.
//! Each test builds a throwaway repo (with a bare "origin") under cargo's target tmp dir.

use std::path::{Path, PathBuf};
use std::process::Command;
use worktree_core::{actions, git};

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

struct Fixture {
    root: PathBuf,
    repo: PathBuf,
}

fn fixture(name: &str) -> Fixture {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let origin = root.join("origin.git");
    let repo = root.join("repo");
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
    Fixture { root, repo }
}

fn commit_file(dir: &Path, file: &str, msg: &str) {
    std::fs::write(dir.join(file), msg).unwrap();
    g(dir, &["add", "."]);
    g(dir, &["commit", "-q", "-m", msg]);
}

fn repo_str(f: &Fixture) -> &str {
    f.repo.to_str().unwrap()
}

#[test]
fn removes_clean_merged_worktree_and_branch() {
    if !worktree_core::proc::available() {
        eprintln!("skipped: worktree removal is refused without `lsof` (Windows)");
        return;
    }
    let f = fixture("merged");
    let wt = f.root.join("wt-merged");
    g(&f.repo, &["worktree", "add", "-q", "-b", "feat/merged", wt.to_str().unwrap()]);
    commit_file(&wt, "b.txt", "feature");
    g(&f.repo, &["merge", "-q", "--no-ff", "-m", "merge feat", "feat/merged"]);
    g(&f.repo, &["push", "-q", "origin", "main"]);

    let r = actions::remove_worktree(repo_str(&f), wt.to_str().unwrap(), false);
    assert!(r.ok, "{}", r.message);
    assert!(!wt.exists());
    assert!(r.undo.is_some());

    let r = actions::delete_branch(repo_str(&f), "feat/merged");
    assert!(r.ok, "{}", r.message);
    assert!(g(&f.repo, &["branch", "--list", "feat/merged"]).is_empty());
}

#[test]
fn refuses_dirty_worktree() {
    let f = fixture("dirty");
    let wt = f.root.join("wt-dirty");
    g(&f.repo, &["worktree", "add", "-q", "-b", "wip", wt.to_str().unwrap()]);
    std::fs::write(wt.join("scratch.txt"), "unsaved").unwrap();

    let r = actions::remove_worktree(repo_str(&f), wt.to_str().unwrap(), false);
    assert!(!r.ok);
    assert!(wt.join("scratch.txt").exists(), "work must survive");
}

#[test]
fn refuses_worktree_with_unpushed_commits_and_unmerged_branch() {
    let f = fixture("unpushed");
    let wt = f.root.join("wt-unpushed");
    g(&f.repo, &["worktree", "add", "-q", "-b", "local-only", wt.to_str().unwrap()]);
    commit_file(&wt, "c.txt", "only here");

    assert!(!actions::remove_worktree(repo_str(&f), wt.to_str().unwrap(), false).ok);
    assert!(wt.exists());

    g(&f.repo, &["worktree", "remove", wt.to_str().unwrap()]);
    let r = actions::delete_branch(repo_str(&f), "local-only");
    assert!(!r.ok, "unique unpushed commits must block deletion");
    assert!(!g(&f.repo, &["branch", "--list", "local-only"]).is_empty());
}

#[test]
fn refuses_main_checkout_default_and_current_branch() {
    let f = fixture("main");
    assert!(!actions::remove_worktree(repo_str(&f), repo_str(&f), false).ok);
    assert!(!actions::delete_branch(repo_str(&f), "main").ok);
}

#[test]
fn deletes_cherry_picked_branch_but_keeps_recovery_hint() {
    let f = fixture("cherry");
    g(&f.repo, &["checkout", "-q", "-b", "picked"]);
    commit_file(&f.repo, "d.txt", "picked change");
    let sha = g(&f.repo, &["rev-parse", "HEAD"]);
    g(&f.repo, &["checkout", "-q", "main"]);
    // Advance main first so the cherry-pick yields a *different* commit id (same patch).
    commit_file(&f.repo, "other.txt", "unrelated");
    g(&f.repo, &["cherry-pick", &sha]);
    g(&f.repo, &["push", "-q", "origin", "main"]);

    let snap = git::snapshot(repo_str(&f)).unwrap();
    let b = snap.branches.iter().find(|b| b.name == "picked").unwrap();
    assert!(b.patch_equivalent && b.action == "Delete", "status={} action={} ahead={} patch_eq={} base={} rationale={}", b.status, b.action, b.ahead_main, b.patch_equivalent, snap.base, b.rationale);

    let r = actions::delete_branch(repo_str(&f), "picked");
    assert!(r.ok, "{}", r.message);
    assert!(r.undo.unwrap().contains(&sha[..7]));
}

#[test]
fn prunes_missing_worktree_directory() {
    let f = fixture("prune");
    let wt = f.root.join("wt-gone");
    g(&f.repo, &["worktree", "add", "-q", "-b", "gone-branch", wt.to_str().unwrap()]);
    std::fs::remove_dir_all(&wt).unwrap();

    let snap = git::snapshot(repo_str(&f)).unwrap();
    assert!(snap.worktrees.iter().any(|w| w.missing));
    assert!(actions::prune_worktrees(repo_str(&f)).ok);
    assert_eq!(git::snapshot(repo_str(&f)).unwrap().worktrees.len(), 1);
}

#[test]
fn ignored_files_block_removal_but_build_output_does_not() {
    if !worktree_core::proc::available() {
        eprintln!("skipped: worktree removal is refused without `lsof` (Windows)");
        return;
    }
    let f = fixture("ignored");
    commit_file(&f.repo, ".gitignore", ".env\nnode_modules/\n");
    g(&f.repo, &["push", "-q", "origin", "main"]);

    // only regenerable build output is ignored -> removal allowed
    let ok_wt = f.root.join("wt-build");
    g(&f.repo, &["worktree", "add", "-q", "-b", "build-only", ok_wt.to_str().unwrap()]);
    std::fs::create_dir_all(ok_wt.join("node_modules")).unwrap();
    std::fs::write(ok_wt.join("node_modules/x.js"), "x").unwrap();
    let r = actions::remove_worktree(repo_str(&f), ok_wt.to_str().unwrap(), false);
    assert!(r.ok, "{}", r.message);

    // a gitignored .env would be silently deleted by `git worktree remove` -> must refuse
    let env_wt = f.root.join("wt-env");
    g(&f.repo, &["worktree", "add", "-q", "-b", "has-env", env_wt.to_str().unwrap()]);
    std::fs::write(env_wt.join(".env"), "SECRET=1").unwrap();
    let r = actions::remove_worktree(repo_str(&f), env_wt.to_str().unwrap(), false);
    assert!(!r.ok);
    assert!(r.message.contains(".env"), "{}", r.message);
    assert!(env_wt.join(".env").exists(), "ignored file must survive");
}

#[test]
fn bare_repo_has_no_main_checkout() {
    let f = fixture("bare");
    let bare = f.root.join("bare.git");
    g(&f.root, &["clone", "-q", "--bare", f.root.join("origin.git").to_str().unwrap(), bare.to_str().unwrap()]);
    let wt = f.root.join("bare-wt");
    g(&bare, &["worktree", "add", "-q", "-b", "topic", wt.to_str().unwrap(), "main"]);

    let snap = git::snapshot(bare.to_str().unwrap()).unwrap();
    assert_eq!(snap.worktrees.len(), 1, "the bare repo itself is not a worktree");
    assert!(snap.worktrees.iter().all(|w| !w.is_main), "no worktree may be mistaken for the main checkout");
    assert!(snap.current_branch.is_none());
}

#[test]
fn tag_sharing_a_branch_name_does_not_rename_the_branch() {
    let f = fixture("tagname");
    g(&f.repo, &["branch", "dup"]);
    g(&f.repo, &["tag", "dup"]);
    let snap = git::snapshot(repo_str(&f)).unwrap();
    assert!(snap.branches.iter().any(|b| b.name == "dup"), "got {:?}", snap.branches.iter().map(|b| &b.name).collect::<Vec<_>>());
}

#[test]
fn merge_commit_disguise_is_not_patch_equivalent() {
    let f = fixture("evil");
    g(&f.repo, &["checkout", "-q", "-b", "evil"]);
    commit_file(&f.repo, "e.txt", "same");
    let e1 = g(&f.repo, &["rev-parse", "HEAD"]);
    g(&f.repo, &["checkout", "-q", "main"]);
    commit_file(&f.repo, "m.txt", "main moves");
    g(&f.repo, &["cherry-pick", &e1]);
    g(&f.repo, &["push", "-q", "origin", "main"]);
    g(&f.repo, &["checkout", "-q", "evil"]);
    g(&f.repo, &["merge", "-q", "--no-edit", "main"]);
    g(&f.repo, &["checkout", "-q", "main"]);

    let snap = git::snapshot(repo_str(&f)).unwrap();
    let b = snap.branches.iter().find(|b| b.name == "evil").unwrap();
    assert!(!b.patch_equivalent, "a range containing a merge commit must not count as applied");
    assert!(!actions::delete_branch(repo_str(&f), "evil").ok);
}

#[test]
fn deleted_upstream_is_not_reported_as_pushed() {
    let f = fixture("gone");
    let wt = f.root.join("wt-gone-up");
    g(&f.repo, &["worktree", "add", "-q", "-b", "gone-up", wt.to_str().unwrap()]);
    commit_file(&wt, "g.txt", "work");
    g(&wt, &["push", "-q", "-u", "origin", "gone-up"]);
    g(&f.repo, &["push", "-q", "origin", "--delete", "gone-up"]);
    g(&f.repo, &["fetch", "-q", "--prune"]);

    let snap = git::snapshot(repo_str(&f)).unwrap();
    let w = snap.worktrees.iter().find(|w| w.name == "wt-gone-up").unwrap();
    assert!(w.upstream_gone);
    assert_eq!(w.status, "NEEDS MERGE");
    assert!(w.reasons.join(" ").contains("deleted"), "{:?}", w.reasons);
    assert!(!actions::remove_worktree(repo_str(&f), wt.to_str().unwrap(), false).ok);
    assert!(wt.exists());
}

#[test]
fn git_commands_ignore_repo_controlled_fsmonitor() {
    // A hostile repo config must not get to run code just because we looked at the repo.
    let f = fixture("fsmon");
    let marker = f.root.join("PWNED");
    g(&f.repo, &["config", "core.fsmonitor", &format!("touch {}; echo", marker.display())]);
    let _ = git::snapshot(repo_str(&f)).unwrap();
    assert!(!marker.exists(), "fsmonitor hook from repo config was executed");
}

/// A branch whose upstream was deleted on the remote but that has commits of its own: the ordinary delete
/// refuses it; the explicit, acknowledged one removes it and returns a way back.
#[test]
fn deletes_a_gone_branch_only_when_acknowledged() {
    let f = fixture("gone-branch");
    g(&f.repo, &["checkout", "-q", "-b", "squashed"]);
    commit_file(&f.repo, "s.txt", "work");
    g(&f.repo, &["push", "-q", "-u", "origin", "squashed"]);
    g(&f.repo, &["checkout", "-q", "main"]);
    g(&f.repo, &["push", "-q", "origin", "--delete", "squashed"]);
    g(&f.repo, &["fetch", "-q", "--prune"]);
    let tip = g(&f.repo, &["rev-parse", "squashed"]);

    let snap = git::snapshot(repo_str(&f)).unwrap();
    let b = snap.branches.iter().find(|b| b.name == "squashed").unwrap();
    assert!(b.upstream_gone && b.action == "Review" && !b.deletable);
    assert!(!actions::delete_branch(repo_str(&f), "squashed").ok, "the ordinary delete must still refuse it");
    assert!(!actions::delete_gone_branch(repo_str(&f), "squashed", false).ok, "no acknowledgement, no deletion");
    assert!(!g(&f.repo, &["branch", "--list", "squashed"]).is_empty());

    let r = actions::delete_gone_branch(repo_str(&f), "squashed", true);
    assert!(r.ok, "{}", r.message);
    assert!(g(&f.repo, &["branch", "--list", "squashed"]).is_empty());
    let undo = r.undo.expect("an undo command");
    assert!(undo.contains(&tip), "undo recreates the branch at its old tip");
}

#[test]
fn the_gone_delete_refuses_everything_else() {
    let f = fixture("gone-refuse");
    // not gone: a branch with no upstream at all
    g(&f.repo, &["branch", "local-only"]);
    commit_file(&f.repo, "x.txt", "ahead");
    assert!(!actions::delete_gone_branch(repo_str(&f), "local-only", true).ok);
    assert!(!actions::delete_gone_branch(repo_str(&f), "main", true).ok);
    assert!(!actions::delete_gone_branch(repo_str(&f), "--force", true).ok);
    assert!(!actions::delete_gone_branch(repo_str(&f), "nope", true).ok);
    // gone, but checked out in a worktree
    let wt = f.root.join("wt-held");
    g(&f.repo, &["worktree", "add", "-q", "-b", "held", wt.to_str().unwrap()]);
    commit_file(&wt, "h.txt", "held");
    g(&wt, &["push", "-q", "-u", "origin", "held"]);
    g(&f.repo, &["push", "-q", "origin", "--delete", "held"]);
    g(&f.repo, &["fetch", "-q", "--prune"]);
    assert!(!actions::delete_gone_branch(repo_str(&f), "held", true).ok);
}

/// A worktree `feat` that tracks origin/feat, which is one commit ahead of it.
fn behind_fixture(name: &str) -> (Fixture, PathBuf) {
    let f = fixture(name);
    // the fixture's origin is a local folder, which the hardened git environment refuses unless the repository allows it
    g(&f.repo, &["config", "protocol.file.allow", "always"]);
    let wt = f.root.join("wt");
    g(&f.repo, &["worktree", "add", "-q", "-b", "feat", wt.to_str().unwrap()]);
    commit_file(&wt, "b.txt", "one");
    commit_file(&wt, "c.txt", "two");
    g(&wt, &["push", "-q", "-u", "origin", "feat"]);
    g(&wt, &["reset", "-q", "--hard", "HEAD~1"]);
    (f, wt)
}

fn pull(f: &Fixture, wt: &Path) -> actions::ActionResult {
    actions::pull_worktree(repo_str(f), wt.to_str().unwrap(), true)
}

#[test]
fn pull_fast_forwards_then_reports_up_to_date() {
    let (f, wt) = behind_fixture("pull-ff");
    let r = pull(&f, &wt);
    assert!(r.ok, "{}", r.message);
    assert!(wt.join("c.txt").exists());
    assert!(r.undo.is_some());
    let r = pull(&f, &wt);
    assert!(r.ok && r.message == "already up to date", "{}", r.message);
}

#[test]
fn pull_refuses_diverged_dirty_and_clobbering() {
    let (f, wt) = behind_fixture("pull-refuse");
    let head = g(&wt, &["rev-parse", "HEAD"]);

    std::fs::write(wt.join("a.txt"), "edited\n").unwrap();
    let r = pull(&f, &wt);
    assert!(!r.ok && r.message.contains("uncommitted"), "{}", r.message);
    g(&wt, &["checkout", "-q", "--", "a.txt"]);

    std::fs::write(wt.join("c.txt"), "mine").unwrap();
    let r = pull(&f, &wt);
    assert!(!r.ok, "{}", r.message);
    assert_eq!(std::fs::read_to_string(wt.join("c.txt")).unwrap(), "mine");
    assert_eq!(g(&wt, &["rev-parse", "HEAD"]), head);
    std::fs::remove_file(wt.join("c.txt")).unwrap();

    commit_file(&wt, "d.txt", "local");
    let r = pull(&f, &wt);
    assert!(!r.ok && r.message.contains("not a fast-forward"), "{}", r.message);
}

#[test]
fn pull_refuses_without_upstream_or_branch() {
    let f = fixture("pull-none");
    let wt = f.root.join("wt");
    g(&f.repo, &["worktree", "add", "-q", "-b", "local", wt.to_str().unwrap()]);
    let r = pull(&f, &wt);
    assert!(!r.ok && r.message.contains("no upstream"), "{}", r.message);
    g(&wt, &["checkout", "-q", "--detach"]);
    let r = pull(&f, &wt);
    assert!(!r.ok && r.message.contains("not on a branch"), "{}", r.message);
}

#[cfg(unix)]
#[test]
fn pull_refuses_while_a_program_runs_in_the_worktree_but_not_in_a_nested_one() {
    if !worktree_core::proc::available() {
        eprintln!("skipped: needs `lsof`");
        return;
    }
    let (f, wt) = behind_fixture("pull-busy");
    let head = g(&wt, &["rev-parse", "HEAD"]);
    let nested = wt.join("nested");
    g(&f.repo, &["worktree", "add", "-q", "-b", "inner", nested.to_str().unwrap()]);
    let run_in = |dir: &Path| Command::new("sleep").arg("30").current_dir(dir).spawn().unwrap();

    let mut busy = run_in(&wt);
    let r = actions::pull_worktree(repo_str(&f), wt.to_str().unwrap(), false);
    let _ = busy.kill();
    let _ = busy.wait();
    assert!(!r.ok && r.message.contains("still in use"), "{}", r.message);
    assert_eq!(g(&wt, &["rev-parse", "HEAD"]), head);

    let mut elsewhere = run_in(&nested);
    let r = actions::pull_worktree(repo_str(&f), wt.to_str().unwrap(), false);
    let _ = elsewhere.kill();
    let _ = elsewhere.wait();
    assert!(r.ok, "{}", r.message);
}
