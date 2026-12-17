//! Worktree evidence: verdicts for clean and dirty worktrees, refusals of paths that are not a registered worktree, path hazards, odd
//! file names, caps, and read-only behaviour, on throwaway repos.

use std::path::{Path, PathBuf};
use std::process::Command;
use worktree_core::evidence::{worktree_evidence, Verdict, WorktreeEvidence, WorktreeVerdict, MAX_FILES};

const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };
static TICK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A fixture git command that ignores the developer's global and system config, with deterministic, increasing commit dates.
fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    let when = format!("{} +0000", 1_600_000_000 + TICK.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
    c.env("GIT_AUTHOR_DATE", &when).env("GIT_COMMITTER_DATE", &when);
    c.env("GIT_CONFIG_GLOBAL", NULL_DEVICE)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_CONFIG")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"]);
    c
}

fn g(dir: &Path, args: &[&str]) -> String {
    let out = git(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct Fx {
    root: PathBuf,
    repo: PathBuf,
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

impl Fx {
    fn r(&self) -> &str {
        s(&self.repo)
    }
    /// A linked worktree at `<root>/<name>` on a new branch `name` from `from`.
    fn add(&self, name: &str, from: &str) -> PathBuf {
        let wt = self.root.join(name);
        g(&self.repo, &["worktree", "add", "-q", "-b", name, s(&wt), from]);
        wt
    }
    fn ev(&self, wt: &Path) -> WorktreeEvidence {
        worktree_evidence(self.r(), s(wt)).unwrap()
    }
}

fn commit(dir: &Path, rel: &str, body: &str, msg: &str) {
    std::fs::write(dir.join(rel), body).unwrap();
    g(dir, &["add", "-A"]);
    g(dir, &["commit", "-q", "-m", msg]);
}

/// main with a.txt and b.txt.
fn fixture(name: &str) -> Fx {
    fixture_with(name, &[])
}

/// `fixture`, with repository config `(key, value)` pairs set right after `git init`, before any commit.
fn fixture_with(name: &str, config: &[(&str, &str)]) -> Fx {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("wev-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    g(&repo, &["init", "-q", "-b", "main"]);
    // no background maintenance or gc: git can prune a worktree record a test is still building
    for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0")] {
        g(&repo, &["config", k, v]);
    }
    for (key, value) in config {
        g(&repo, &["config", key, value]);
    }
    std::fs::write(repo.join("b.txt"), "b\n").unwrap();
    commit(&repo, "a.txt", "a\n", "init");
    Fx { root, repo }
}

/// A worktree `feat` whose one commit is fast-forward merged into main.
fn merged(name: &str) -> (Fx, PathBuf) {
    merged_from(fixture(name))
}

/// `merged`, on a fixture already made.
fn merged_from(f: Fx) -> (Fx, PathBuf) {
    let wt = f.add("feat", "main");
    commit(&wt, "a.txt", "a\nfeat\n", "feat");
    g(&f.repo, &["merge", "-q", "--ff-only", "feat"]);
    (f, wt)
}

fn has(ev: &WorktreeEvidence, needle: &str) -> bool {
    ev.reasons.iter().any(|r| r.contains(needle))
}

#[test]
fn clean_worktree_on_a_merged_branch_is_superseded() {
    let (f, wt) = merged("clean");
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::Superseded, "{:?}", ev.reasons);
    assert!(!ev.is_main && !ev.detached && !ev.missing);
    assert_eq!(ev.branch.as_deref(), Some("feat"));
    assert_eq!(ev.head.len(), 40);
    assert_eq!(ev.branch_evidence.as_ref().unwrap().verdict, Verdict::AllOnDefault);
    let c = ev.changes.as_ref().unwrap();
    assert!(c.tracked.is_empty() && c.untracked.is_empty() && c.conflicted == 0 && !c.truncated);
    assert_eq!(serde_json::to_value(&ev).unwrap()["verdict"], "superseded");
}

#[test]
fn every_kind_of_uncommitted_change_makes_a_merged_worktree_superseded_but_dirty() {
    type Change = dyn Fn(&Path);
    let cases: [(&str, &Change, &str); 5] = [
        ("modified", &|wt| std::fs::write(wt.join("a.txt"), "changed\n").unwrap(), " M"),
        ("deleted", &|wt| std::fs::remove_file(wt.join("b.txt")).unwrap(), " D"),
        (
            "staged",
            &|wt| {
                std::fs::write(wt.join("new.txt"), "n\n").unwrap();
                g(wt, &["add", "new.txt"]);
            },
            "A ",
        ),
        ("untracked", &|wt| std::fs::write(wt.join("u.txt"), "u\n").unwrap(), "??"),
        (
            "staged-delete",
            &|wt| {
                g(wt, &["rm", "-q", "b.txt"]);
            },
            "D ",
        ),
    ];
    for (name, change, code) in cases {
        let (f, wt) = merged(&format!("dirty-{name}"));
        change(&wt);
        let ev = f.ev(&wt);
        assert_eq!(ev.verdict, WorktreeVerdict::SupersededButDirty, "{name}: {:?}", ev.reasons);
        assert!(has(&ev, "not compared"), "{:?}", ev.reasons);
        let c = ev.changes.as_ref().unwrap();
        if code == "??" {
            assert_eq!(c.untracked, vec!["u.txt".to_string()]);
        } else {
            assert_eq!(c.tracked.len(), 1, "{name}: {:?}", c.tracked);
            assert_eq!(c.tracked[0].status, code, "{name}");
        }
        assert_eq!(serde_json::to_value(&ev).unwrap()["verdict"], "superseded-but-dirty");
    }
}

#[test]
fn a_conflict_makes_a_merged_worktree_superseded_but_dirty() {
    let (f, wt) = merged("conflict");
    // a branch from before feat that edits a.txt differently, merged into feat's worktree: a.txt conflicts, HEAD stays at the merged tip
    let side = f.add("side", "main~1");
    commit(&side, "a.txt", "a\nside\n", "side");
    let out = git(&wt).args(["merge", "side"]).output().unwrap();
    assert!(!out.status.success(), "the merge must conflict");
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::SupersededButDirty, "{:?}", ev.reasons);
    let c = ev.changes.as_ref().unwrap();
    assert_eq!(c.conflicted, 1);
    assert!(c.tracked.iter().any(|t| t.path == "a.txt" && t.status == "UU"), "{:?}", c.tracked);
}

#[test]
fn clean_unique_and_partly_merged_worktrees() {
    let f = fixture("unique");
    let wt = f.add("feat", "main");
    commit(&wt, "a.txt", "a\nfeat\n", "feat");
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::UniqueWork, "{:?}", ev.reasons);
    assert_eq!(serde_json::to_value(&ev).unwrap()["verdict"], "unique-work");

    // a second commit; cherry-pick only the first onto main
    let first = g(&wt, &["rev-parse", "HEAD"]);
    commit(&wt, "b.txt", "b\nfeat\n", "feat 2");
    g(&f.repo, &["cherry-pick", &first]);
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::PartlyOnDefault, "{:?}", ev.reasons);
    assert_eq!(serde_json::to_value(&ev).unwrap()["verdict"], "partly-on-default");

    // dirty and only partly merged: never better than unique work
    std::fs::write(wt.join("u.txt"), "u\n").unwrap();
    assert_eq!(f.ev(&wt).verdict, WorktreeVerdict::UniqueWork);
}

#[test]
fn detached_head_is_judged_by_its_commit() {
    let (f, wt) = merged("detached");
    g(&wt, &["checkout", "-q", "--detach", "HEAD"]);
    let ev = f.ev(&wt);
    assert!(ev.detached && ev.branch.is_none());
    assert_eq!(ev.verdict, WorktreeVerdict::Superseded, "{:?}", ev.reasons);
    assert_eq!(ev.branch_evidence.as_ref().unwrap().tip, ev.head);

    commit(&wt, "a.txt", "a\ndetached work\n", "only here");
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::UniqueWork, "{:?}", ev.reasons);
    assert_eq!(ev.branch_evidence.as_ref().unwrap().commits.len(), 1);
}

#[test]
fn locked_prunable_and_missing_worktrees_are_unknown() {
    let (f, wt) = merged("locked");
    g(&f.repo, &["worktree", "lock", "--reason", "on a usb stick", s(&wt)]);
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::Unknown);
    assert_eq!(ev.locked.as_deref(), Some("on a usb stick"));
    assert!(has(&ev, "locked (on a usb stick)"), "{:?}", ev.reasons);
    g(&f.repo, &["worktree", "unlock", s(&wt)]);

    // prunable: the .git file is gone, so the folder is no worktree any more (git would find the parent repository there)
    std::fs::remove_file(wt.join(".git")).unwrap();
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::Unknown);
    assert!(ev.prunable.is_some() && ev.changes.is_none() && !ev.missing);
    assert!(has(&ev, "prunable"), "{:?}", ev.reasons);

    std::fs::remove_dir_all(&wt).unwrap();
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::Unknown);
    assert!(ev.missing && ev.changes.is_none());
    assert!(has(&ev, "folder is missing"), "{:?}", ev.reasons);
}

#[test]
fn the_main_checkout_is_unknown() {
    let (f, _wt) = merged("main");
    let ev = f.ev(&f.repo);
    assert!(ev.is_main);
    assert_eq!(ev.verdict, WorktreeVerdict::Unknown);
    assert!(has(&ev, "main checkout"), "{:?}", ev.reasons);
}

#[test]
fn paths_that_are_not_a_registered_worktree_are_refused() {
    let (f, wt) = merged("refused");
    std::fs::create_dir_all(wt.join("sub")).unwrap();
    let other = f.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    g(&other, &["init", "-q"]);
    for p in [wt.join("sub"), other.clone(), f.root.join("nowhere"), f.root.clone()] {
        let e = worktree_evidence(f.r(), s(&p)).unwrap_err();
        assert!(e.contains("not a registered worktree"), "{p:?}: {e}");
    }
    assert!(worktree_evidence(f.r(), "").is_err());
    // the same worktree named in another letter case is still found where the file system ignores case
    if cfg!(any(windows, target_os = "macos")) {
        let upper = s(&wt).to_uppercase();
        assert_eq!(worktree_evidence(f.r(), &upper).unwrap().verdict, WorktreeVerdict::Superseded);
    }
}

#[test]
fn a_symlink_or_junction_to_a_worktree_is_refused() {
    let (f, wt) = merged("link");
    let link = f.root.join("link");
    #[cfg(windows)]
    {
        let out = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link.to_str().unwrap().replace('/', "\\"))
            .arg(wt.to_str().unwrap().replace('/', "\\"))
            .output()
            .unwrap();
        assert!(out.status.success(), "mklink /J failed: {}", String::from_utf8_lossy(&out.stdout));
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&wt, &link).unwrap();
    for named in [s(&link).to_string(), format!("{}/", s(&link)), format!("{}{}", s(&link), std::path::MAIN_SEPARATOR)] {
        let e = worktree_evidence(f.r(), &named).unwrap_err();
        assert!(e.contains("symlink or junction"), "{named}: {e}");
    }
    // and the worktree itself still works
    assert_eq!(f.ev(&wt).verdict, WorktreeVerdict::Superseded);
    #[cfg(windows)]
    let _ = std::fs::remove_dir(&link);
}

#[test]
fn a_registered_folder_that_holds_another_repository_is_not_inspected() {
    let (f, wt) = merged("foreign");
    let other = f.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    g(&other, &["init", "-q"]);
    commit(&other, "x.txt", "x\n", "x");
    // the worktree's .git file now points at the other repository
    let other_git = other.join(".git");
    std::fs::write(wt.join(".git"), format!("gitdir: {}\n", s(&other_git).replace('\\', "/"))).unwrap();
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::Unknown, "{:?}", ev.reasons);
    assert!(ev.changes.is_none());
    assert!(has(&ev, "another repository"), "{:?}", ev.reasons);
}

#[test]
fn odd_file_names_are_listed_without_panicking() {
    let (f, wt) = merged("names");
    std::fs::write(wt.join("with space.txt"), "s\n").unwrap();
    #[cfg(unix)]
    std::fs::write(wt.join("new\nline.txt"), "n\n").unwrap();
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::SupersededButDirty);
    let u = &ev.changes.as_ref().unwrap().untracked;
    assert!(u.contains(&"with space.txt".to_string()), "{u:?}");
    #[cfg(unix)]
    assert!(u.contains(&"new\nline.txt".to_string()), "{u:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_non_utf8_file_name_is_listed_lossily() {
    use std::os::unix::ffi::OsStrExt;
    let (f, wt) = merged("nonutf8");
    std::fs::write(wt.join(std::ffi::OsStr::from_bytes(b"bad\xff.txt")), "x\n").unwrap();
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::SupersededButDirty);
    assert_eq!(ev.changes.as_ref().unwrap().untracked, vec!["bad\u{fffd}.txt".to_string()]);
}

#[test]
fn the_listing_is_capped_and_marked_truncated() {
    let (f, wt) = merged("caps");
    let dir = wt.join("many");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..MAX_FILES + 5 {
        std::fs::write(dir.join(format!("{i:05}")), "").unwrap();
    }
    std::fs::write(wt.join("a.txt"), "changed\n").unwrap();
    let ev = f.ev(&wt);
    let c = ev.changes.as_ref().unwrap();
    assert!(c.truncated);
    assert_eq!(c.tracked.len() + c.untracked.len(), MAX_FILES);
    assert_eq!(c.tracked.len(), 1, "tracked changes are listed first");
    assert_eq!(ev.verdict, WorktreeVerdict::SupersededButDirty);
    assert!(has(&ev, "1 tracked change(s) and 2005 untracked file(s); only the first 2000 are listed"), "{:?}", ev.reasons);
}

#[test]
fn ignored_files_are_only_counted() {
    let (f, wt) = merged("ignored");
    commit(&wt, ".gitignore", "*.log\nbuild/\n", "ignore");
    g(&f.repo, &["merge", "-q", "--ff-only", "feat"]);
    std::fs::write(wt.join("x.log"), "x").unwrap();
    std::fs::create_dir_all(wt.join("build")).unwrap();
    for i in 0..3 {
        std::fs::write(wt.join("build").join(format!("{i}.o")), "").unwrap();
    }
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::Superseded, "{:?}", ev.reasons);
    let c = ev.changes.as_ref().unwrap();
    assert_eq!(c.ignored_count, 2, "x.log and build/");
    assert!(c.untracked.is_empty() && c.tracked.is_empty());
    assert!(has(&ev, "2 ignored"), "{:?}", ev.reasons);
}

fn snapshot(f: &Fx, wt: &Path) -> (String, Vec<u8>, String) {
    let refs = g(&f.repo, &["for-each-ref", "--format=%(refname) %(objectname)"]);
    let gitdir = PathBuf::from(g(wt, &["rev-parse", "--path-format=absolute", "--git-dir"]));
    let index = std::fs::read(gitdir.join("index")).unwrap();
    (refs, index, g(wt, &["rev-parse", "HEAD"]))
}

/// Push a file's mtime an hour ahead of the index, so git cannot trust the cached stat and must read the file (no sleeping, and it
/// works on volumes with coarse mtime granularity).
fn bump_mtime(p: &Path) {
    let t = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    std::fs::OpenOptions::new().write(true).open(p).unwrap().set_modified(t).unwrap();
}

#[test]
fn status_runs_no_filter_or_fsmonitor_and_writes_nothing() {
    let (f, wt) = merged("readonly");
    commit(&wt, ".gitattributes", "*.txt filter=evil\n", "attrs");
    g(&f.repo, &["merge", "-q", "--ff-only", "feat"]);
    let marker = f.root.join("marker");
    let m = s(&marker).replace('\\', "/");
    g(&f.repo, &["config", "filter.evil.clean", &format!("touch '{m}'; cat")]);
    g(&f.repo, &["config", "filter.evil.required", "true"]);
    g(&f.repo, &["config", "core.fsmonitor", &format!("touch '{m}.fsmonitor'; false")]);
    // same size, new content and a new mtime: git must read the file to compare it, which runs the clean filter in a plain `git status`
    std::fs::write(wt.join("a.txt"), "a\nFEAT\n").unwrap();
    bump_mtime(&wt.join("a.txt"));
    let gitdir = PathBuf::from(g(&wt, &["-c", "core.fsmonitor=false", "rev-parse", "--path-format=absolute", "--git-dir"]));
    let before = std::fs::read(gitdir.join("index")).unwrap();
    let refs = g(&f.repo, &["-c", "core.fsmonitor=false", "for-each-ref", "--format=%(refname) %(objectname)"]);

    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::SupersededButDirty, "{:?}", ev.reasons);
    assert!(!marker.exists(), "the clean filter ran");
    assert!(!f.root.join("marker.fsmonitor").exists(), "fsmonitor ran");
    assert_eq!(std::fs::read(gitdir.join("index")).unwrap(), before, "the index was rewritten");
    assert!(!gitdir.join("index.lock").exists());
    assert_eq!(g(&f.repo, &["-c", "core.fsmonitor=false", "for-each-ref", "--format=%(refname) %(objectname)"]), refs);

    // positive control: a plain `git status` on the same fixture does run the clean filter, so the check above can see it
    let _ = git(&wt).args(["-c", "core.fsmonitor=false", "status", "--porcelain"]).output().unwrap();
    assert!(marker.exists(), "the fixture does not exercise the clean filter, so the assertion above proves nothing");
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn a_path_matching_two_registered_worktrees_is_refused() {
    // automatic maintenance off before the first commit: since git 2.54, `commit` and `merge` start a detached
    // `git maintenance run --auto` whose worktree-prune task deletes admin dirs it finds incomplete or duplicated, which raced
    // the hand-made registration below and made the test flaky
    let (f, wt) = merged_from(fixture("twice"));
    // a second registration of the same folder under another letter case; one admin dir name sorts before `feat` and one after,
    // so the refusal cannot depend on the order git or the directory read lists them
    let admin = f.repo.join(".git/worktrees");
    let upper = format!("{}/.git\n", s(&wt).replace('\\', "/").to_uppercase());
    for id in ["a-dup", "z-dup"] {
        // build the admin dir beside the repository and move it in whole, so git never sees a half-written registration
        let staging = f.root.join(format!("{id}-staging"));
        std::fs::create_dir_all(&staging).unwrap();
        for name in ["HEAD", "commondir"] {
            std::fs::copy(admin.join("feat").join(name), staging.join(name)).unwrap();
        }
        std::fs::write(staging.join("gitdir"), &upper).unwrap();
        let dup = admin.join(id);
        std::fs::rename(&staging, &dup).unwrap();
        let listed = g(&f.repo, &["worktree", "list", "--porcelain"]).lines().filter(|l| l.starts_with("worktree ")).count();
        assert_eq!(listed, 3, "the fixture does not register the folder twice, so the assertion below proves nothing");

        let e = worktree_evidence(f.r(), s(&wt)).unwrap_err();
        assert!(e.contains("more than one registered worktree"), "{id}: {e}");
        assert!(dup.join("gitdir").exists(), "{id}: the duplicate registration vanished during the test");
        std::fs::remove_dir_all(&dup).unwrap();
    }
}

#[test]
fn a_clean_run_leaves_refs_head_and_index_untouched() {
    let (f, wt) = merged("untouched");
    // make the index stat-stale (same content, later mtime) so a normal `git status` would refresh and rewrite it
    std::fs::write(wt.join("a.txt"), "a\nfeat\n").unwrap();
    bump_mtime(&wt.join("a.txt"));
    let before = snapshot(&f, &wt);
    assert_eq!(f.ev(&wt).verdict, WorktreeVerdict::Superseded);
    assert_eq!(snapshot(&f, &wt), before);
}

#[test]
fn a_folder_whose_git_file_names_another_worktree_of_the_same_repo_is_not_inspected() {
    let (f, wt) = merged("swapped");
    let other = f.add("other", "main");
    std::fs::copy(other.join(".git"), wt.join(".git")).unwrap();
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::Unknown, "{:?}", ev.reasons);
    assert!(ev.changes.is_none());
    assert!(has(&ev, "another worktree of this repository"), "{:?}", ev.reasons);
}

#[test]
fn edits_hidden_from_git_status_make_it_unknown() {
    let (f, wt) = merged("hidden");
    g(&wt, &["update-index", "--assume-unchanged", "a.txt"]);
    std::fs::write(wt.join("a.txt"), "secret edit\n").unwrap();
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::Unknown, "{:?}", ev.reasons);
    assert!(has(&ev, "assume-unchanged or skip-worktree"), "{:?}", ev.reasons);

    let (f, wt) = merged("hidden-skip");
    g(&wt, &["update-index", "--skip-worktree", "a.txt"]);
    std::fs::write(wt.join("a.txt"), "secret edit\n").unwrap();
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::Unknown, "{:?}", ev.reasons);
    assert!(has(&ev, "assume-unchanged or skip-worktree"), "{:?}", ev.reasons);
}

#[test]
fn state_only_this_worktree_holds_makes_it_unknown() {
    let (f, wt) = merged("state");
    let gitdir = PathBuf::from(g(&wt, &["rev-parse", "--path-format=absolute", "--git-dir"]));
    for (marker, dir, reason) in [
        ("rebase-merge", true, "a rebase is in progress"),
        ("rebase-apply", true, "a rebase or git am is in progress"),
        ("BISECT_LOG", false, "a bisect is in progress"),
        ("sequencer", true, "a cherry-pick or revert sequence is in progress"),
    ] {
        let p = gitdir.join(marker);
        if dir {
            std::fs::create_dir_all(&p).unwrap();
        } else {
            std::fs::write(&p, "").unwrap();
        }
        let ev = f.ev(&wt);
        assert_eq!(ev.verdict, WorktreeVerdict::Unknown, "{marker}: {:?}", ev.reasons);
        assert!(has(&ev, reason), "{marker}: {:?}", ev.reasons);
        if dir {
            std::fs::remove_dir_all(&p).unwrap();
        } else {
            std::fs::remove_file(&p).unwrap();
        }
    }
    assert_eq!(f.ev(&wt).verdict, WorktreeVerdict::Superseded);

    let head = g(&wt, &["rev-parse", "HEAD"]);
    g(&wt, &["update-ref", "refs/worktree/keep", &head]);
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::Unknown, "{:?}", ev.reasons);
    assert!(has(&ev, "refs of its own"), "{:?}", ev.reasons);
    g(&wt, &["update-ref", "-d", "refs/worktree/keep"]);
    assert_eq!(f.ev(&wt).verdict, WorktreeVerdict::Superseded);
}

#[test]
fn a_partial_clone_is_not_inspected() {
    let (f, wt) = merged("promisor");
    g(&f.repo, &["config", "remote.origin.promisor", "true"]);
    let ev = f.ev(&wt);
    assert_eq!(ev.verdict, WorktreeVerdict::Unknown, "{:?}", ev.reasons);
    assert!(ev.changes.is_none());
    assert!(has(&ev, "partial clone"), "{:?}", ev.reasons);
}

#[test]
fn a_clean_tree_with_a_merge_in_progress_is_superseded_but_dirty() {
    let (f, wt) = merged("mergehead");
    // a merge left with nothing to resolve and no change to the tree: only MERGE_HEAD records it
    let gitdir = PathBuf::from(g(&wt, &["rev-parse", "--path-format=absolute", "--git-dir"]));
    let head = g(&wt, &["rev-parse", "HEAD"]);
    for (marker, reason) in [("MERGE_HEAD", "a merge is in progress"), ("CHERRY_PICK_HEAD", "a cherry-pick is in progress"), ("REVERT_HEAD", "a revert is in progress")] {
        std::fs::write(gitdir.join(marker), format!("{head}\n")).unwrap();
        let ev = f.ev(&wt);
        let c = ev.changes.as_ref().unwrap();
        assert!(c.tracked.is_empty() && c.untracked.is_empty() && c.conflicted == 0);
        assert_eq!(ev.verdict, WorktreeVerdict::SupersededButDirty, "{marker}: {:?}", ev.reasons);
        assert!(has(&ev, reason), "{marker}: {:?}", ev.reasons);
        std::fs::remove_file(gitdir.join(marker)).unwrap();
    }
    assert_eq!(f.ev(&wt).verdict, WorktreeVerdict::Superseded);
}

#[test]
fn a_worktree_with_a_submodule_is_unknown() {
    let f = fixture("submodule");
    let head = g(&f.repo, &["rev-parse", "HEAD"]);
    g(&f.repo, &["update-index", "--add", "--cacheinfo", &format!("160000,{head},sub")]);
    g(&f.repo, &["commit", "-q", "-m", "submodule"]);
    let wt = f.add("feat", "main");
    commit(&wt, "a.txt", "a\nfeat\n", "feat");
    g(&f.repo, &["merge", "-q", "--ff-only", "feat"]);
    let ev = f.ev(&wt);
    assert_eq!(ev.branch_evidence.as_ref().unwrap().verdict, Verdict::AllOnDefault);
    assert_eq!(ev.verdict, WorktreeVerdict::Unknown, "{:?}", ev.reasons);
    assert!(has(&ev, "submodules"), "{:?}", ev.reasons);
}

#[test]
fn an_unborn_branch_is_unknown() {
    let f = fixture("unborn");
    let wt = f.add("feat", "main");
    g(&wt, &["checkout", "-q", "--orphan", "fresh"]);
    let ev = f.ev(&wt);
    assert_eq!(ev.branch.as_deref(), Some("fresh"));
    assert_eq!(ev.verdict, WorktreeVerdict::Unknown, "{:?}", ev.reasons);
}

#[test]
fn a_registered_worktree_folder_that_is_a_link_is_refused() {
    let (f, wt) = merged("reglink");
    let real = f.root.join("real");
    std::fs::rename(&wt, &real).unwrap();
    #[cfg(windows)]
    {
        let out = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(wt.to_str().unwrap().replace('/', "\\"))
            .arg(real.to_str().unwrap().replace('/', "\\"))
            .output()
            .unwrap();
        assert!(out.status.success(), "mklink /J failed: {}", String::from_utf8_lossy(&out.stdout));
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &wt).unwrap();
    // naming the real folder resolves to the registered (linked) path, which must still be refused
    let e = worktree_evidence(f.r(), s(&real)).unwrap_err();
    assert!(e.contains("registered worktree folder is a symlink or junction"), "{e}");
    #[cfg(windows)]
    let _ = std::fs::remove_dir(&wt);
}

#[test]
fn the_bare_repository_itself_is_refused() {
    let f = fixture("bare");
    let bare = f.root.join("bare.git");
    g(&f.root, &["clone", "-q", "--bare", s(&f.repo), s(&bare)]);
    let e = worktree_evidence(s(&bare), s(&bare)).unwrap_err();
    assert!(e.contains("bare repository"), "{e}");
}

#[cfg(unix)]
#[test]
fn a_directory_git_cannot_open_makes_the_verdict_unknown_not_clean() {
    use std::os::unix::fs::PermissionsExt;
    let (f, wt) = merged("unreadable");
    let secret = wt.join("hidden");
    std::fs::create_dir_all(&secret).unwrap();
    std::fs::write(secret.join("work.txt"), "unsaved work").unwrap();
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o000)).unwrap();
    // as root the directory stays readable and there is nothing to test
    let readable = std::fs::read_dir(&secret).is_ok();
    let ev = f.ev(&wt);
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o755)).unwrap();
    if readable {
        return;
    }
    assert_eq!(ev.verdict, WorktreeVerdict::Unknown, "{:?}", ev.reasons);
    assert!(has(&ev, "incomplete") || has(&ev, "reported a problem"), "{:?}", ev.reasons);
}
