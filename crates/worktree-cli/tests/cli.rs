//! Runs the real binary against throwaway repos.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn g(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
}

fn fixture(name: &str) -> (PathBuf, PathBuf) {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    g(&repo, &["init", "-q"]);
    // no background maintenance or gc: git can prune a worktree record a test is still building
    for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0")] {
        g(&repo, &["config", k, v]);
    }
    std::fs::write(repo.join("a.txt"), "a").unwrap();
    g(&repo, &["add", "."]);
    g(&repo, &["commit", "-q", "-m", "init"]);
    g(&repo, &["branch", "feature/x"]);
    (root, repo)
}

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_worktree-explorer-cli")).args(args).output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn scan_json_finds_repo() {
    let (root, _) = fixture("scan");
    let o = cli(&["scan", "--root", root.to_str().unwrap(), "--json"]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!(v[0]["name"], "repo");
}

#[test]
fn snapshot_json_and_text() {
    let (_, repo) = fixture("snap");
    let o = cli(&["snapshot", repo.to_str().unwrap(), "--json"]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["defaultBranch"], "main");
    assert!(v["branches"].as_array().unwrap().iter().any(|b| b["name"] == "feature/x"));

    let t = cli(&["snapshot", repo.to_str().unwrap()]);
    let s = text(&t.stdout);
    assert!(s.contains("WORKTREES (1)") && s.contains("feature/x"), "{s}");
}

#[test]
fn read_only_snapshot_changes_nothing() {
    let (_, repo) = fixture("ro");
    let before = Command::new("git").arg("-C").arg(&repo).args(["for-each-ref"]).output().unwrap().stdout;
    cli(&["snapshot", repo.to_str().unwrap()]);
    let after = Command::new("git").arg("-C").arg(&repo).args(["for-each-ref"]).output().unwrap().stdout;
    assert_eq!(before, after);
}

#[test]
fn usage_errors_exit_2() {
    assert_eq!(cli(&[]).status.code(), Some(2));
    assert_eq!(cli(&["snapshot"]).status.code(), Some(2)); // missing <repo>
    assert_eq!(cli(&["snapshot", "a", "b"]).status.code(), Some(2)); // too many
    assert_eq!(cli(&["scan", "--bogus"]).status.code(), Some(2));
    assert_eq!(cli(&["scan", "/some/dir"]).status.code(), Some(2)); // not silently ignored
    assert_eq!(cli(&["scan", "--root", "--json"]).status.code(), Some(2)); // option, not a folder
    assert_eq!(cli(&["scan", "--root", "/a", "--root", "/b"]).status.code(), Some(2));
    assert_eq!(cli(&["snapshot", "/x", "--allow-writes"]).status.code(), Some(2));
    assert_eq!(cli(&["snapshot", "--root", "/a", "/x"]).status.code(), Some(2));
}

#[test]
fn per_command_help_prints_usage() {
    let o = cli(&["scan", "--help"]);
    assert_eq!(o.status.code(), Some(0));
    assert!(text(&o.stdout).contains("USAGE"));
}

#[test]
fn not_a_repo_fails_cleanly() {
    // A fresh folder outside any git checkout (the build's own tmp dir can sit inside one).
    let dir = std::env::temp_dir().join(format!("wte-notrepo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let o = cli(&["snapshot", dir.to_str().unwrap()]);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o.stderr).starts_with("error:"), "{}", text(&o.stderr));
    assert!(text(&o.stdout).is_empty());
}

#[test]
fn help_and_version() {
    assert!(text(&cli(&["--help"]).stdout).contains("clean up safely"));
    assert!(text(&cli(&["--version"]).stdout).contains("worktree-explorer-cli"));
}

// ---- changing commands: they go through core, so the core refusals must show up here ----

fn run_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_worktree-explorer-cli")).args(args).current_dir(dir).stdin(std::process::Stdio::null()).output().unwrap()
}

fn branches(repo: &Path) -> String {
    let o = Command::new("git").arg("-C").arg(repo).args(["branch", "--format=%(refname:short)"]).output().unwrap();
    text(&o.stdout)
}

fn remote_fixture(name: &str) -> (PathBuf, PathBuf) {
    let (root, repo) = fixture(name);
    let origin = root.join("origin.git");
    g(&root, &["init", "-q", "--bare", origin.to_str().unwrap()]);
    g(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
    g(&repo, &["push", "-q", "-u", "origin", "main"]);
    g(&repo, &["remote", "set-head", "origin", "main"]);
    (root, repo)
}

#[test]
fn delete_branch_without_yes_or_terminal_is_refused() {
    let (_, repo) = remote_fixture("noyes");
    let o = cli(&["delete-branch", repo.to_str().unwrap(), "feature/x"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o.stderr).contains("--yes"));
    assert!(branches(&repo).contains("feature/x"), "must not delete without confirmation");
}

#[test]
fn delete_merged_branch_with_yes_prints_undo() {
    let (_, repo) = remote_fixture("del");
    let o = cli(&["delete-branch", repo.to_str().unwrap(), "feature/x", "--yes"]);
    assert!(o.status.success(), "{}{}", text(&o.stdout), text(&o.stderr));
    assert!(text(&o.stdout).contains("undo:"));
    assert!(!branches(&repo).contains("feature/x"));
}

#[test]
fn delete_branch_with_unmerged_work_is_refused_even_with_yes() {
    let (root, repo) = remote_fixture("unmerged");
    let wt = root.join("wt");
    g(&repo, &["worktree", "add", "-q", "-b", "feat/wip", wt.to_str().unwrap()]);
    std::fs::write(wt.join("b.txt"), "b").unwrap();
    g(&wt, &["add", "."]);
    g(&wt, &["commit", "-q", "-m", "wip"]);
    g(&repo, &["worktree", "remove", "--force", wt.to_str().unwrap()]);
    let o = cli(&["delete-branch", repo.to_str().unwrap(), "feat/wip", "--yes"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(branches(&repo).contains("feat/wip"), "unmerged commits must survive");
}

#[test]
fn remove_dirty_worktree_is_refused_even_with_yes() {
    let (root, repo) = remote_fixture("dirty");
    let wt = root.join("wt-dirty");
    g(&repo, &["worktree", "add", "-q", "-b", "feat/dirty", wt.to_str().unwrap()]);
    std::fs::write(wt.join("scratch.txt"), "x").unwrap();
    let o = cli(&["remove-worktree", repo.to_str().unwrap(), wt.to_str().unwrap(), "--yes"]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stdout));
    assert!(wt.join("scratch.txt").exists(), "dirty files must survive");
}

#[test]
fn remove_clean_merged_worktree_with_yes() {
    let (root, repo) = remote_fixture("rm");
    let wt = root.join("wt-clean");
    g(&repo, &["worktree", "add", "-q", "-b", "feat/clean", wt.to_str().unwrap()]);
    let o = cli(&["remove-worktree", repo.to_str().unwrap(), wt.to_str().unwrap(), "--yes"]);
    // With no `lsof` this is refused by design; with it, the clean worktree goes away.
    if worktree_core_has_lsof() {
        assert!(o.status.success(), "{}{}", text(&o.stdout), text(&o.stderr));
        assert!(!wt.exists());
    } else {
        assert_eq!(o.status.code(), Some(1));
        assert!(wt.exists());
    }
}

fn worktree_core_has_lsof() -> bool {
    Command::new("lsof").arg("-v").output().is_ok()
}

#[test]
fn remove_unknown_path_is_rejected() {
    let (root, repo) = remote_fixture("unk");
    let o = cli(&["remove-worktree", repo.to_str().unwrap(), root.to_str().unwrap(), "--yes"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o.stderr).contains("not a worktree"));
}

#[test]
fn removing_the_main_checkout_is_refused() {
    let (_, repo) = remote_fixture("main");
    let o = cli(&["remove-worktree", repo.to_str().unwrap(), repo.to_str().unwrap(), "--yes"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(repo.join("a.txt").exists());
}

#[test]
fn prune_and_fetch_run() {
    // No remote here on purpose: core's hardened git environment refuses the `file` transport,
    // so a remote that is a local folder cannot be fetched.
    let (_, repo) = fixture("pf");
    let d = repo.to_str().unwrap();
    assert!(run_in(&repo, &["prune", d, "--yes"]).status.success());
    assert!(run_in(&repo, &["fetch", d]).status.success());
    assert_eq!(run_in(&repo, &["fetch", "/definitely/not/a/repo"]).status.code(), Some(1));
}

#[test]
fn compare_prints_states_and_diffs_and_is_read_only() {
    let (root, repo) = fixture("compare");
    let wt = root.join("wt-x");
    g(&repo, &["worktree", "add", "-q", "-b", "x", wt.to_str().unwrap()]);
    std::fs::write(wt.join("a.txt"), "edited").unwrap();
    let r = repo.to_str().unwrap();

    let o = cli(&["compare", r, "a.txt", "--diff"]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    let s = text(&o.stdout);
    assert!(s.contains("subject") && s.contains("differs") && s.contains("wt-x"), "{s}");
    assert!(s.contains("-a\n+edited"), "{s}");

    let o = cli(&["compare", r, "a.txt", "--json", "--committed"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["source"], "committed");
    assert_eq!(v["versions"][1]["state"], "identical");

    // --from picks the subject
    let o = cli(&["compare", r, "a.txt", "--from", wt.to_str().unwrap(), "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["versions"][0]["name"], "wt-x");

    // the file is never touched
    assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap(), "edited");
}

#[test]
fn compare_rejects_bad_usage_and_unsafe_paths() {
    let (_, repo) = fixture("compare-bad");
    let r = repo.to_str().unwrap();
    assert_eq!(cli(&["compare", r]).status.code(), Some(2));
    assert_eq!(cli(&["compare", r, "a.txt", "--from"]).status.code(), Some(2));
    assert_eq!(cli(&["snapshot", r, "--diff"]).status.code(), Some(2));
    assert_eq!(cli(&["compare", r, "../etc/passwd"]).status.code(), Some(1));
    assert_eq!(cli(&["compare", r, "nope.txt"]).status.code(), Some(1));
}
