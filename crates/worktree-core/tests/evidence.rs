//! Branch evidence: verdict rules, odd file names, caps, refusals and read-only behaviour, on throwaway repos.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use worktree_core::evidence::{branch_evidence, BranchEvidence, Verdict, MAX_COMMITS, MAX_FILES};

/// The null device, as git on this platform accepts it for `GIT_CONFIG_GLOBAL`.
const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// A fixture git command that ignores the developer's global and system config (an excludesFile, hooksPath or autocrlf there would
/// otherwise change what the fixtures commit), with the few settings the fixtures need passed explicitly.
/// Every fixture git command gets its own, later commit and committer time, so two commits with the same parent, tree and message made in
/// the same second (a commit and its cherry-pick) can never come out with the same id.
static TICK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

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

/// Feed a stream to `git fast-import` (paths are written as C-quoted strings, so any byte is possible).
fn fast_import(dir: &Path, stream: &[u8]) {
    let mut child = git(dir)
        .args(["-c", "core.protectNTFS=false", "fast-import", "--quiet", "--force"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stream).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "fast-import failed: {}", String::from_utf8_lossy(&out.stderr));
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

impl Fx {
    fn r(&self) -> &str {
        self.repo.to_str().unwrap()
    }
    fn write(&self, rel: &str, body: &str) {
        std::fs::write(self.repo.join(rel), body).unwrap();
    }
    fn commit(&self, msg: &str) {
        g(&self.repo, &["add", "-A"]);
        g(&self.repo, &["commit", "-q", "-m", msg]);
    }
    fn ev(&self, branch: &str) -> BranchEvidence {
        branch_evidence(self.r(), branch).unwrap()
    }
}

fn empty_fixture(name: &str) -> Fx {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("ev-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    g(&repo, &["init", "-q", "-b", "main"]);
    // no background maintenance or gc: git can prune a worktree record a test is still building
    for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0")] {
        g(&repo, &["config", k, v]);
    }
    Fx { root, repo }
}

/// main with a.txt and b.txt, then a `feat` branch checked out at main.
fn fixture(name: &str) -> Fx {
    let f = empty_fixture(name);
    f.write("a.txt", "a\n");
    f.write("b.txt", "b\n");
    f.commit("init");
    g(&f.repo, &["checkout", "-q", "-b", "feat"]);
    f
}

fn has(ev: &BranchEvidence, needle: &str) -> bool {
    ev.reasons.iter().any(|r| r.contains(needle))
}

#[test]
fn fast_forward_merged_branch_is_all_on_default() {
    let f = fixture("ff");
    f.write("a.txt", "a\nfeat\n");
    f.commit("feat");
    g(&f.repo, &["checkout", "-q", "main"]);
    g(&f.repo, &["merge", "-q", "--ff-only", "feat"]);
    let ev = f.ev("feat");
    assert_eq!(ev.verdict, Verdict::AllOnDefault, "{:?}", ev.reasons);
    assert!(ev.is_ancestor_of_default);
    assert!(ev.commits.is_empty() && ev.files.is_empty());
    assert!(has(&ev, "ancestor:"));
    assert_eq!(ev.default_branch, "main");
    assert_eq!(ev.compared_with, "main");
    assert_eq!(ev.tip.len(), 40);
    assert_eq!(ev.merge_base.as_deref(), Some(ev.tip.as_str()));
}

#[test]
fn rebased_or_cherry_picked_branch_is_all_on_default_via_patch_equivalence() {
    let f = fixture("cherry");
    f.write("a.txt", "a\none\n");
    f.commit("one");
    f.write("b.txt", "b\ntwo\n");
    f.commit("two");
    g(&f.repo, &["checkout", "-q", "main"]);
    f.write("c.txt", "unrelated\n");
    f.commit("unrelated");
    g(&f.repo, &["cherry-pick", "main..feat"]);
    let ev = f.ev("feat");
    assert_eq!(ev.verdict, Verdict::AllOnDefault, "{:?}", ev.reasons);
    assert!(!ev.is_ancestor_of_default);
    assert_eq!(ev.commits.len(), 2);
    assert!(ev.commits.iter().all(|c| c.applied && !c.is_merge));
    assert_eq!(ev.commits[0].subject, "two", "newest first");
    assert!(has(&ev, "patch-equivalent:"), "{:?}", ev.reasons);
    assert!(has(&ev, "patch ids ignore whitespace changes and do not notice a later revert"), "{:?}", ev.reasons);
    assert!(!has(&ev, "differ from main today"), "every file is identical here: {:?}", ev.reasons);
}

#[test]
fn patch_equivalence_that_today_s_content_contradicts_says_so() {
    // patch ids ignore whitespace: main applies the same line at another indentation, which git cherry still calls equivalent
    let f = fixture("ws");
    g(&f.repo, &["checkout", "-q", "main"]);
    f.write("a.txt", "if x:\n    a()\n");
    f.commit("base");
    g(&f.repo, &["checkout", "-q", "-B", "feat", "main"]);
    f.write("a.txt", "if x:\n    a()\n    b()\n");
    f.commit("b inside");
    g(&f.repo, &["checkout", "-q", "main"]);
    f.write("a.txt", "if x:\n    a()\nb()\n");
    f.commit("b outside");
    let ev = f.ev("feat");
    assert!(ev.commits[0].applied, "git cherry calls it equivalent: {:?}", ev.commits);
    assert!(!ev.files[0].identical_on_default);
    assert_eq!(ev.verdict, Verdict::AllOnDefault, "the spec's cherry rule still fires: {:?}", ev.reasons);
    assert!(has(&ev, "1 of 1 changed file(s) differ from main today"), "{:?}", ev.reasons);
}

#[test]
fn unrelated_history_is_never_accepted_by_the_cherry_rule() {
    let f = fixture("orphan");
    // an orphan commit with exactly main's root content: its patch matches main's root commit, but the histories share nothing
    g(&f.repo, &["checkout", "-q", "--orphan", "lone"]);
    f.commit("same as init, unrelated");
    let ev = f.ev("lone");
    assert!(ev.merge_base.is_none());
    assert!(ev.commits.iter().all(|c| c.applied), "git cherry matches it to main's root: {:?}", ev.commits);
    assert_ne!(ev.verdict, Verdict::AllOnDefault, "{:?}", ev.reasons);
    assert!(has(&ev, "shares no history"), "{:?}", ev.reasons);
}

#[test]
fn criss_cross_history_is_never_accepted_by_the_content_rule() {
    let f = fixture("crisscross");
    f.write("b.txt", "b\nfeat\n");
    f.commit("feat b");
    let b1 = g(&f.repo, &["rev-parse", "HEAD"]);
    g(&f.repo, &["checkout", "-q", "main"]);
    f.write("a.txt", "a\nmain\n");
    f.commit("main a");
    let a1 = g(&f.repo, &["rev-parse", "HEAD"]);
    g(&f.repo, &["merge", "-q", "--no-ff", "-m", "main takes feat", &b1]);
    g(&f.repo, &["checkout", "-q", "feat"]);
    g(&f.repo, &["merge", "-q", "--no-ff", "-m", "feat takes main", &a1]);
    let ev = f.ev("feat");
    assert!(ev.files.iter().all(|x| x.identical_on_default), "both tips hold the same content: {:?}", ev.files);
    assert_ne!(ev.verdict, Verdict::AllOnDefault, "{:?}", ev.reasons);
    assert!(has(&ev, "more than one merge-base"), "{:?}", ev.reasons);
}

#[test]
fn a_branch_whose_commits_change_nothing_is_not_all_on_default() {
    let f = fixture("emptycommit");
    g(&f.repo, &["commit", "-q", "--allow-empty", "-m", "nothing"]);
    let ev = f.ev("feat");
    assert!(ev.files.is_empty());
    assert_ne!(ev.verdict, Verdict::AllOnDefault, "{:?}", ev.reasons);
    assert!(has(&ev, "change no file in total"), "{:?}", ev.reasons);
}

#[test]
fn squash_merged_branch_is_all_on_default_via_identical_content() {
    let f = fixture("squash");
    f.write("a.txt", "a\none\n");
    f.commit("one");
    f.write("a.txt", "a\none\ntwo\n");
    f.write("n.txt", "new\n");
    f.commit("two");
    g(&f.repo, &["checkout", "-q", "main"]);
    g(&f.repo, &["merge", "-q", "--squash", "feat"]);
    g(&f.repo, &["commit", "-q", "-m", "squashed"]);
    let ev = f.ev("feat");
    assert_eq!(ev.verdict, Verdict::AllOnDefault, "{:?}", ev.reasons);
    assert!(ev.commits.iter().all(|c| !c.applied), "a squash is not patch-equivalent to the individual commits");
    assert!(has(&ev, "content-identical:"));
    assert!(!has(&ev, "patch-equivalent:"));
    assert_eq!(ev.files.len(), 2);
    assert!(ev.files.iter().all(|x| x.identical_on_default));
}

#[test]
fn unique_branch_is_unique_work() {
    let f = fixture("unique");
    f.write("a.txt", "a\nmine\n");
    f.commit("mine");
    let ev = f.ev("feat");
    assert_eq!(ev.verdict, Verdict::UniqueWork, "{:?}", ev.reasons);
    assert_eq!(ev.commits.len(), 1);
    assert!(!ev.commits[0].applied);
    assert_eq!(ev.files.len(), 1);
    let a = &ev.files[0];
    assert_eq!((a.path.as_str(), a.change.as_str(), a.identical_on_default, a.added, a.removed), ("a.txt", "M", false, Some(1), Some(0)));
}

#[test]
fn one_of_two_commits_cherry_picked_is_partly_on_default() {
    let f = fixture("partly");
    f.write("a.txt", "a\none\n");
    f.commit("one");
    let one = g(&f.repo, &["rev-parse", "HEAD"]);
    f.write("b.txt", "b\ntwo\n");
    f.commit("two");
    g(&f.repo, &["checkout", "-q", "main"]);
    g(&f.repo, &["cherry-pick", &one]);
    let ev = f.ev("feat");
    assert_eq!(ev.verdict, Verdict::PartlyOnDefault, "{:?}", ev.reasons);
    let applied: Vec<(&str, bool)> = ev.commits.iter().map(|c| (c.subject.as_str(), c.applied)).collect();
    assert_eq!(applied, vec![("two", false), ("one", true)]);
    let ident: Vec<(&str, bool)> = ev.files.iter().map(|x| (x.path.as_str(), x.identical_on_default)).collect();
    assert_eq!(ident, vec![("a.txt", true), ("b.txt", false)]);
}

#[test]
fn a_branch_with_a_merge_commit_is_never_accepted_by_the_cherry_rule() {
    let f = fixture("merge");
    f.write("a.txt", "a\nfeat\n");
    f.commit("feat");
    let feat_commit = g(&f.repo, &["rev-parse", "HEAD"]);
    g(&f.repo, &["checkout", "-q", "-b", "side", "main"]);
    f.write("s.txt", "side\n");
    f.commit("side");
    let side_commit = g(&f.repo, &["rev-parse", "HEAD"]);
    // an "evil" merge: the merge commit itself adds a file no ordinary commit carries
    g(&f.repo, &["checkout", "-q", "feat"]);
    g(&f.repo, &["merge", "-q", "--no-ff", "--no-commit", "side"]);
    f.write("evil.txt", "only in the merge\n");
    g(&f.repo, &["add", "evil.txt"]);
    g(&f.repo, &["commit", "-q", "-m", "merge side"]);
    g(&f.repo, &["checkout", "-q", "main"]);
    g(&f.repo, &["cherry-pick", &feat_commit, &side_commit]);

    let ev = f.ev("feat");
    let non_merges: Vec<_> = ev.commits.iter().filter(|c| !c.is_merge).collect();
    assert_eq!(non_merges.len(), 2);
    assert!(non_merges.iter().all(|c| c.applied), "every ordinary commit is patch-equivalent");
    let merge = ev.commits.iter().find(|c| c.is_merge).unwrap();
    assert!(!merge.applied);
    assert_ne!(ev.verdict, Verdict::AllOnDefault, "{:?}", ev.reasons);
    assert_eq!(ev.verdict, Verdict::PartlyOnDefault);
    assert!(has(&ev, "merge commit(s)"));
    assert!(ev.files.iter().any(|x| x.path == "evil.txt" && !x.identical_on_default));
}

#[test]
fn a_file_main_changed_again_is_not_identical() {
    let f = fixture("later");
    // two commits, so the squash is not patch-equivalent to either and only the content rule can prove it
    f.write("a.txt", "a\nfeat\n");
    f.commit("feat a");
    f.write("b.txt", "b\nfeat\n");
    f.commit("feat b");
    g(&f.repo, &["checkout", "-q", "main"]);
    g(&f.repo, &["merge", "-q", "--squash", "feat"]);
    g(&f.repo, &["commit", "-q", "-m", "squashed"]);
    assert_eq!(f.ev("feat").verdict, Verdict::AllOnDefault);
    f.write("a.txt", "a\nfeat\nlater on main\n");
    f.commit("main edits a.txt again");
    let ev = f.ev("feat");
    assert_eq!(ev.verdict, Verdict::PartlyOnDefault, "{:?}", ev.reasons);
    assert!(!has(&ev, "content-identical:"));
    let ident: Vec<(&str, bool)> = ev.files.iter().map(|x| (x.path.as_str(), x.identical_on_default)).collect();
    assert_eq!(ident, vec![("a.txt", false), ("b.txt", true)]);
}

#[test]
fn deleted_and_added_files() {
    let f = fixture("adddel");
    std::fs::remove_file(f.repo.join("b.txt")).unwrap();
    f.write("n.txt", "new\n");
    f.commit("delete b, add n");
    let ev = f.ev("feat");
    let rows: Vec<(&str, &str, bool)> = ev.files.iter().map(|x| (x.path.as_str(), x.change.as_str(), x.identical_on_default)).collect();
    assert_eq!(rows, vec![("b.txt", "D", false), ("n.txt", "A", false)]);
    assert_eq!(ev.verdict, Verdict::UniqueWork);

    g(&f.repo, &["checkout", "-q", "main"]);
    g(&f.repo, &["merge", "-q", "--squash", "feat"]);
    g(&f.repo, &["commit", "-q", "-m", "squashed"]);
    let ev = f.ev("feat");
    assert!(ev.files.iter().all(|x| x.identical_on_default), "a file deleted on both sides counts as identical");
    assert_eq!(ev.verdict, Verdict::AllOnDefault, "{:?}", ev.reasons);
}

#[test]
fn binary_file_has_no_line_counts() {
    let f = fixture("binary");
    std::fs::write(f.repo.join("x.bin"), [0u8, 1, 2, 3, 0, 255]).unwrap();
    f.commit("binary");
    let ev = f.ev("feat");
    let x = ev.files.iter().find(|x| x.path == "x.bin").unwrap();
    assert_eq!((x.added, x.removed), (None, None));
    assert_eq!(x.change, "A");
}

#[test]
fn odd_file_names_spaces_newlines_and_non_utf8() {
    let f = fixture("names");
    let base = g(&f.repo, &["rev-parse", "main"]);
    // one commit on `odd` adding three awkward names; `main` later gets only the first two with the same content
    let stream = format!(
        "commit refs/heads/odd\ncommitter t <t@example.com> 1700000000 +0000\ndata 3\nodd\nfrom {base}\n\
         M 100644 inline \"with space.txt\"\ndata 2\ns\n\
         M 100644 inline \"new\\nline.txt\"\ndata 2\nn\n\
         M 100644 inline \"caf\\351.txt\"\ndata 2\nc\n\n\
         commit refs/heads/main\ncommitter t <t@example.com> 1700000001 +0000\ndata 3\nmn\nfrom {base}\n\
         M 100644 inline \"with space.txt\"\ndata 2\ns\n\
         M 100644 inline \"new\\nline.txt\"\ndata 2\nn\n\n"
    );
    fast_import(&f.repo, stream.as_bytes());
    let ev = f.ev("odd");
    let rows: Vec<(&str, bool)> = ev.files.iter().map(|x| (x.path.as_str(), x.identical_on_default)).collect();
    assert_eq!(rows, vec![("caf\u{fffd}.txt", false), ("new\nline.txt", true), ("with space.txt", true)], "lossy for display only");
    assert_eq!(ev.verdict, Verdict::PartlyOnDefault, "{:?}", ev.reasons);
    assert!(ev.files.iter().all(|x| x.change == "A" && x.added == Some(1)));
}

// Linux only: macOS file systems (APFS, HFS+) refuse non-UTF-8 names with EILSEQ, and Windows names are UTF-16. The fast-import test
// above covers non-UTF-8 object names on every platform.
#[cfg(target_os = "linux")]
#[test]
fn non_utf8_name_from_the_filesystem() {
    use std::os::unix::ffi::OsStrExt;
    let f = fixture("nonutf8");
    let name = std::ffi::OsStr::from_bytes(b"bad\xff.txt");
    std::fs::write(f.repo.join(name), "x\n").unwrap();
    f.commit("non-utf8");
    let ev = f.ev("feat");
    assert_eq!(ev.files.len(), 1);
    assert_eq!(ev.files[0].path, "bad\u{fffd}.txt");
    assert!(!ev.files[0].identical_on_default);
    // a different non-UTF-8 name that is lossily equal must never be taken for it
    g(&f.repo, &["checkout", "-q", "main"]);
    std::fs::write(f.repo.join(std::ffi::OsStr::from_bytes(b"bad\xfe.txt")), "x\n").unwrap();
    f.commit("lookalike");
    let ev = f.ev("feat");
    assert!(!ev.files[0].identical_on_default);
    assert_eq!(ev.verdict, Verdict::UniqueWork);
}

#[test]
fn a_nonexistent_branch_is_unknown() {
    let f = fixture("missing");
    let ev = f.ev("nope");
    assert_eq!(ev.verdict, Verdict::Unknown);
    assert!(has(&ev, "no local branch named"), "{:?}", ev.reasons);
    assert!(ev.tip.is_empty());
    // a remote-tracking name is not a local branch
    g(&f.repo, &["update-ref", "refs/remotes/origin/only-remote", "main"]);
    assert_eq!(f.ev("only-remote").verdict, Verdict::Unknown);
    // `rev-parse` would also try refs/heads/refs/heads/<name>; an exact lookup must not
    g(&f.repo, &["branch", "-q", "refs/heads/ghost"]);
    assert_eq!(f.ev("ghost").verdict, Verdict::Unknown);
}

#[test]
fn option_like_and_malformed_branch_names_are_refused() {
    let f = fixture("names-refused");
    for bad in ["-D", "--all", "", "a..b", "feat~1", "feat^", "x:y", "a\nb", "@{-1}", "a b"] {
        assert!(branch_evidence(f.r(), bad).is_err(), "{bad:?} must be refused");
    }
    assert!(branch_evidence(f.r(), "feat").is_ok());
}

#[test]
fn an_empty_repo_and_a_repo_without_a_default_branch_are_unknown() {
    let f = empty_fixture("empty");
    let ev = f.ev("main");
    assert_eq!(ev.verdict, Verdict::Unknown, "{:?}", ev.reasons);

    let f = empty_fixture("nodefault");
    g(&f.repo, &["checkout", "-q", "-b", "work"]);
    f.write("a.txt", "a\n");
    f.commit("init");
    let ev = f.ev("work");
    assert_eq!(ev.verdict, Verdict::Unknown, "{:?}", ev.reasons);
    assert!(has(&ev, "default branch"));
}

#[test]
fn a_branch_that_points_at_a_non_commit_is_unknown() {
    let f = fixture("blobref");
    let blob = g(&f.repo, &["rev-parse", "main:a.txt"]);
    std::fs::create_dir_all(f.repo.join(".git/refs/heads")).unwrap();
    std::fs::write(f.repo.join(".git/refs/heads/blobby"), format!("{blob}\n")).unwrap();
    let ev = f.ev("blobby");
    assert_eq!(ev.verdict, Verdict::Unknown);
    assert!(has(&ev, "not a commit"), "{:?}", ev.reasons);
}

#[test]
fn caps_truncate_the_lists_but_not_the_verdict() {
    let f = fixture("caps");
    let base = g(&f.repo, &["rev-parse", "main"]);
    let n = MAX_COMMITS + 5;
    let mut s = String::new();
    // `many`: n commits, each adding cNNN.txt; main gets patch-equivalent commits for all but the OLDEST one, which falls outside the
    // listed (newest) MAX_COMMITS
    s.push_str(&format!("reset refs/heads/many\nfrom {base}\n\n"));
    for i in 0..n {
        s.push_str(&format!("commit refs/heads/many\ncommitter t <t@example.com> {} +0000\ndata 4\nb{:03}\nM 100644 inline c{i:03}.txt\ndata 4\n{i:03}\n\n", 1_700_000_000 + i, i % 1000));
    }
    s.push_str(&format!("reset refs/heads/main\nfrom {base}\n\n"));
    for i in 1..n {
        s.push_str(&format!("commit refs/heads/main\ncommitter t <t@example.com> {} +0000\ndata 4\nm{:03}\nM 100644 inline c{i:03}.txt\ndata 4\n{i:03}\n\n", 1_700_100_000 + i, i % 1000));
    }
    // `wide`: one commit adding MAX_FILES+5 files; main gets all of them but the LAST by path, which falls outside the listed MAX_FILES
    let w = MAX_FILES + 5;
    s.push_str(&format!("commit refs/heads/wide\ncommitter t <t@example.com> 1700200000 +0000\ndata 4\nwide\nfrom {base}\n"));
    for i in 0..w {
        s.push_str(&format!("M 100644 inline w{i:05}.txt\ndata 2\nw\n"));
    }
    s.push_str("\ncommit refs/heads/main\ncommitter t <t@example.com> 1700300000 +0000\ndata 4\nmain\n");
    for i in 0..w - 1 {
        s.push_str(&format!("M 100644 inline w{i:05}.txt\ndata 2\nw\n"));
    }
    s.push('\n');
    fast_import(&f.repo, s.as_bytes());

    let ev = f.ev("many");
    assert!(ev.commits_truncated);
    assert_eq!(ev.commits.len(), MAX_COMMITS);
    assert!(ev.commits.iter().all(|c| c.applied), "every listed commit is applied");
    assert_eq!(ev.verdict, Verdict::PartlyOnDefault, "the unlisted oldest commit is not applied: {:?}", ev.reasons);
    assert!(has(&ev, "only the newest"));

    let ev = f.ev("wide");
    assert!(ev.files_truncated);
    assert_eq!(ev.files.len(), MAX_FILES);
    assert!(ev.files.iter().all(|x| x.identical_on_default), "every listed file is identical");
    assert_eq!(ev.verdict, Verdict::PartlyOnDefault, "the unlisted last file differs: {:?}", ev.reasons);
    assert!(has(&ev, "only the first"));
}

#[test]
fn a_bare_repository_works() {
    let f = fixture("bare-src");
    f.write("a.txt", "a\nmine\n");
    f.commit("mine");
    let bare = f.root.join("bare.git");
    g(&f.root, &["clone", "-q", "--bare", f.r(), bare.to_str().unwrap()]);
    let ev = branch_evidence(bare.to_str().unwrap(), "feat").unwrap();
    assert_eq!(ev.verdict, Verdict::UniqueWork, "{:?}", ev.reasons);
    assert_eq!(ev.files.len(), 1);
}

#[test]
fn the_remote_tracking_default_is_preferred() {
    let f = fixture("remote-src");
    g(&f.repo, &["checkout", "-q", "main"]);
    let clone = f.root.join("clone");
    g(&f.root, &["clone", "-q", f.r(), clone.to_str().unwrap()]);
    g(&clone, &["checkout", "-q", "-b", "local", "origin/main"]);
    std::fs::write(clone.join("a.txt"), "a\nlocal\n").unwrap();
    g(&clone, &["commit", "-q", "-am", "local"]);
    // merged into the local main only, not pushed: not on the default branch yet
    g(&clone, &["checkout", "-q", "main"]);
    g(&clone, &["merge", "-q", "--ff-only", "local"]);
    let ev = branch_evidence(clone.to_str().unwrap(), "local").unwrap();
    assert_eq!(ev.compared_with, "origin/main");
    assert_eq!(ev.verdict, Verdict::UniqueWork, "{:?}", ev.reasons);
}

/// Everything under .git, with sizes and modification times, plus refs: any write shows up as a difference.
fn repo_state(repo: &Path) -> Vec<String> {
    fn walk(dir: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let m = e.metadata().unwrap();
            if m.is_dir() {
                walk(&e.path(), out);
            } else {
                out.push(format!("{} {} {:?}", e.path().display(), m.len(), m.modified().ok()));
            }
        }
    }
    let mut out = vec![g(repo, &["for-each-ref"]), g(repo, &["reflog", "--all"]), std::fs::read_to_string(repo.join(".git/HEAD")).unwrap()];
    walk(&repo.join(".git"), &mut out);
    out.sort();
    out
}

#[test]
fn it_never_modifies_the_repo_or_runs_repository_configured_programs() {
    let f = fixture("readonly");
    f.write("a.txt", "a\nfeat\n");
    f.write("b.txt", "b\nfeat\n");
    f.commit("feat");
    g(&f.repo, &["checkout", "-q", "main"]);
    g(&f.repo, &["merge", "-q", "--squash", "feat"]);
    g(&f.repo, &["commit", "-q", "-m", "squashed"]);
    g(&f.repo, &["checkout", "-q", "feat"]);

    // one script per kind of trap, each with its own marker, so each trap can be shown to be live on its own
    // `tail` is `cat` for a filter or textconv (pass the content through); empty for fsmonitor, which must not wait for input and whose
    // empty answer git treats as "no data"
    let trap = |name: &str, tail: &str| -> (PathBuf, String) {
        let marker = f.root.join(format!("marker-{name}"));
        let script = f.root.join(format!("{name}.sh"));
        std::fs::write(&script, format!("#!/bin/sh\necho ran >> '{}'\n{tail}\n", marker.to_str().unwrap().replace('\\', "/"))).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        (marker, format!("sh '{}'", script.to_str().unwrap().replace('\\', "/")))
    };
    let (marker, cmd) = trap("evil", "cat");
    let (fs_marker, fs_cmd) = trap("fsmonitor", "");
    for (k, v) in [
        ("core.fsmonitor", fs_cmd.as_str()),
        ("filter.evil.clean", cmd.as_str()),
        ("filter.evil.smudge", cmd.as_str()),
        ("filter.evil.required", "true"),
        ("diff.evil.textconv", cmd.as_str()),
        ("diff.external", cmd.as_str()),
        ("log.showSignature", "true"),
        ("gpg.program", cmd.as_str()),
        ("core.pager", cmd.as_str()),
    ] {
        g(&f.repo, &["config", k, v]);
    }
    std::fs::write(f.repo.join(".git/info/attributes"), "* filter=evil diff=evil\n").unwrap();
    // the trap is live: a porcelain diff with textconv runs it
    let _ = git(&f.repo).args(["diff", "--textconv", "--no-ext-diff", "main~1", "main"]).output().unwrap();
    assert!(marker.exists(), "sanity: the configured program must be runnable, or this test proves nothing");
    std::fs::remove_file(&marker).unwrap();
    // and the fsmonitor trap is live: an index-reading command without the crate's hardening runs it
    let _ = git(&f.repo).args(["-c", "filter.evil.clean=", "-c", "filter.evil.required=false", "status", "--porcelain"]).output().unwrap();
    assert!(fs_marker.exists(), "sanity: core.fsmonitor must run for an index-reading command, or this test proves nothing");
    std::fs::remove_file(&fs_marker).unwrap();
    let _ = std::fs::remove_file(&marker);
    // let a slow filesystem settle timestamps before the snapshot
    std::thread::sleep(std::time::Duration::from_millis(50));

    let before = repo_state(&f.repo);
    let ev = f.ev("feat");
    assert_eq!(ev.verdict, Verdict::AllOnDefault, "{:?}", ev.reasons);
    let _ = f.ev("main");
    let _ = f.ev("missing");
    assert!(!marker.exists(), "a repository-configured program ran");
    assert!(!fs_marker.exists(), "the repository's fsmonitor ran");
    assert_eq!(repo_state(&f.repo), before, "the repository changed");
}

#[test]
fn the_default_branch_itself_is_unknown() {
    let f = fixture("itself");
    let ev = f.ev("main");
    assert_eq!(ev.verdict, Verdict::Unknown, "comparing main with itself must never read as all on default");
    assert!(has(&ev, "is the default branch"), "{:?}", ev.reasons);
}

#[test]
fn a_path_that_is_not_a_repository_is_unknown_with_the_real_cause() {
    // outside the build folder, which sits inside this project's own repository
    let plain = std::env::temp_dir().join(format!("wte-ev-plain-{}", std::process::id()));
    std::fs::create_dir_all(&plain).unwrap();
    let ev = branch_evidence(plain.to_str().unwrap(), "feat").unwrap();
    let _ = std::fs::remove_dir_all(&plain);
    assert_eq!(ev.verdict, Verdict::Unknown);
    assert!(!has(&ev, "no local branch named"), "{:?}", ev.reasons);
    assert!(has(&ev, "not a git repository"), "{:?}", ev.reasons);
}

#[test]
fn a_submodule_change_hidden_by_ignore_all_is_never_all_on_default() {
    let f = fixture("submodule");
    let base = g(&f.repo, &["rev-parse", "main"]);
    let gm = "[submodule \"lib\"]\n\tpath = lib\n\turl = ./lib\n\tignore = all\n";
    // base: .gitmodules with ignore = all and a gitlink; feat bumps the gitlink and edits README in one commit; main takes only the
    // README edit, so with the gitlink hidden both the patch and the content would look identical
    let stream = format!(
        "commit refs/heads/main\ncommitter t <t@example.com> 1700000000 +0000\ndata 2\nsm\nfrom {base}\n\
         M 100644 inline .gitmodules\ndata {}\n{gm}\n\
         M 160000 1111111111111111111111111111111111111111 lib\n\
         M 100644 inline README\ndata 2\nr\n\n\
         commit refs/heads/feat\ncommitter t <t@example.com> 1700000001 +0000\ndata 4\nbump\nfrom refs/heads/main\n\
         M 160000 2222222222222222222222222222222222222222 lib\n\
         M 100644 inline README\ndata 4\nr\nf\n\n\
         commit refs/heads/main\ncommitter t <t@example.com> 1700000002 +0000\ndata 6\nreadme\n\
         M 100644 inline README\ndata 4\nr\nf\n\n",
        gm.len()
    );
    fast_import(&f.repo, stream.as_bytes());
    let ev = f.ev("feat");
    let lib = ev.files.iter().find(|x| x.path == "lib").expect("the gitlink change must be listed");
    assert!(!lib.identical_on_default);
    assert_ne!(ev.verdict, Verdict::AllOnDefault, "{:?}", ev.reasons);
    assert_eq!(ev.verdict, Verdict::PartlyOnDefault);
    assert!(has(&ev, "submodule pointer"), "{:?}", ev.reasons);
}

#[test]
fn fixture_git_ignores_the_developers_global_config() {
    // a global excludesFile ignoring *.bin (or a hooksPath, or autocrlf) would change what the fixtures commit; the fixture command must
    // read only the repository's own config (Git for Windows always ships a system config, so this fails there without the isolation)
    let f = empty_fixture("isolated");
    let out = git(&f.repo).args(["config", "--list", "--show-scope"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let scopes = String::from_utf8_lossy(&out.stdout);
    assert!(!scopes.lines().any(|l| l.starts_with("global") || l.starts_with("system")), "{scopes}");
    assert!(scopes.lines().any(|l| l == "command\tuser.name=t"), "sanity: the fixture's own settings still apply: {scopes}");
}

#[test]
fn a_partial_clone_never_fetches_missing_objects() {
    // source: feat has a commit, main has its cherry-pick, so `git cherry` and `--numstat` both need blob contents; main moves first, so
    // the cherry-pick can never be the very same commit (same parent, tree and second) and fast-forward the comparison away
    let src = fixture("lazy");
    src.write("a.txt", "a\nfeat\n");
    src.commit("feat");
    g(&src.repo, &["checkout", "-q", "main"]);
    src.write("b.txt", "b\nmain\n");
    src.commit("main");
    g(&src.repo, &["cherry-pick", "feat"]);
    g(&src.repo, &["config", "uploadpack.allowFilter", "true"]);

    // a blobless bare clone: every blob is missing and would be fetched on demand from the promisor remote
    let clone = src.root.join("clone.git");
    let url = format!("file://{}", src.repo.to_str().unwrap().replace('\\', "/"));
    let url = if url.starts_with("file:///") { url } else { url.replacen("file://", "file:///", 1) };
    g(&src.root, &["clone", "-q", "--bare", "--filter=blob:none", &url, clone.to_str().unwrap()]);
    let cl = clone.to_str().unwrap();
    assert_eq!(g(&clone, &["config", "remote.origin.promisor"]), "true", "sanity: the clone must be a partial clone");

    // point the promisor remote at ssh with a repository-configured ssh program that leaves a marker and fails
    let marker = src.root.join("marker-ssh");
    let script = src.root.join("ssh.sh");
    std::fs::write(&script, format!("#!/bin/sh\necho ran >> '{}'\nexit 1\n", marker.to_str().unwrap().replace('\\', "/"))).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    g(&clone, &["config", "remote.origin.url", "ssh://example.invalid/repo.git"]);
    g(&clone, &["config", "core.sshCommand", &format!("sh '{}'", script.to_str().unwrap().replace('\\', "/"))]);

    // the trap is live: a plain `git cherry` lazily fetches and runs the configured ssh program
    let _ = git(&clone).args(["cherry", "main", "feat"]).output().unwrap();
    assert!(marker.exists(), "sanity: a lazy fetch must run the configured ssh program, or this test proves nothing");
    std::fs::remove_file(&marker).unwrap();

    let ev = branch_evidence(cl, "feat").unwrap();
    assert!(!marker.exists(), "a missing object was fetched from the promisor remote");
    assert_eq!(ev.verdict, Verdict::Unknown, "a missing object must fail closed: {:?}", ev.reasons);
}

#[test]
fn the_default_branch_asked_for_in_another_letter_case_is_still_refused() {
    let f = fixture("casedefault");
    g(&f.repo, &["checkout", "-q", "main"]);
    // on a case-sensitive file system "MAIN" is simply no branch (Err or Unknown); on a case-insensitive one it must still never read as AllOnDefault
    if let Ok(ev) = branch_evidence(f.r(), "MAIN") {
        assert_eq!(ev.verdict, Verdict::Unknown, "{:?}", ev.reasons);
    }
}

#[test]
fn a_repository_with_a_promisor_remote_is_not_inspected() {
    let f = fixture("promisor");
    f.write("a.txt", "a\nfeat\n");
    f.commit("feat");
    g(&f.repo, &["config", "remote.origin.url", "file:///nonexistent"]);
    g(&f.repo, &["config", "remote.origin.promisor", "true"]);
    let ev = f.ev("feat");
    assert_eq!(ev.verdict, Verdict::Unknown, "{:?}", ev.reasons);
    assert!(has(&ev, "partial clone"), "{:?}", ev.reasons);
}

#[test]
fn an_empty_commit_next_to_squash_applied_changes_is_not_accepted_by_the_content_rule() {
    let f = fixture("emptyplussquash");
    g(&f.repo, &["commit", "-q", "--allow-empty", "-m", "nothing"]);
    f.write("a.txt", "a\nfeat\n");
    f.commit("feat");
    g(&f.repo, &["checkout", "-q", "main"]);
    f.write("a.txt", "a\nfeat\n");
    f.commit("squash of feat");
    let ev = f.ev("feat");
    assert_ne!(ev.verdict, Verdict::AllOnDefault, "{:?}", ev.reasons);
    assert!(has(&ev, "change no file"), "{:?}", ev.reasons);
}
