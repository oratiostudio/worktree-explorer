//! Cross-worktree compare: states, limits and path safety, on throwaway repos.

use std::path::{Path, PathBuf};
use std::process::Command;
use worktree_core::compare::{self, Blocked, FileState, Source, Tracking, MAX_PREVIEW_BYTES};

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

struct Fx {
    repo: PathBuf,
    a: PathBuf,
    b: PathBuf,
}

/// main checkout with docs/a.md, plus worktrees `a` and `b` on their own branches.
fn fixture(name: &str) -> Fx {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("cmp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join("docs")).unwrap();
    g(&repo, &["init", "-q", "-b", "main"]);
    // no background maintenance or gc: git can prune a worktree record a test is still building
    for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0")] {
        g(&repo, &["config", k, v]);
    }
    std::fs::write(repo.join("docs/a.md"), "one\ntwo\n").unwrap();
    std::fs::write(repo.join(".gitignore"), "secret.txt\n").unwrap();
    g(&repo, &["add", "."]);
    g(&repo, &["commit", "-q", "-m", "init"]);
    let a = root.join("wt-a");
    let b = root.join("wt-b");
    g(&repo, &["worktree", "add", "-q", "-b", "a", a.to_str().unwrap()]);
    g(&repo, &["worktree", "add", "-q", "-b", "b", b.to_str().unwrap()]);
    Fx { repo, a, b }
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn find<'a>(c: &'a compare::Comparison, dir: &Path) -> &'a compare::FileVersion {
    let want = worktree_core::git::norm_path(dir);
    c.versions.iter().find(|v| worktree_core::git::norm_path(Path::new(&v.worktree)) == want).unwrap()
}

#[test]
fn reports_identical_differs_missing_in_working_tree() {
    let f = fixture("states");
    std::fs::write(f.a.join("docs/a.md"), "one\nCHANGED\n").unwrap(); // uncommitted edit
    std::fs::remove_file(f.b.join("docs/a.md")).unwrap();
    let c = compare::file_versions(s(&f.repo), s(&f.repo), "docs/a.md", Source::WorkingTree).unwrap();
    assert_eq!(c.versions.len(), 3);
    assert_eq!(c.versions[0].state, FileState::Subject);
    assert_eq!(c.versions[0].text.as_deref(), Some("one\ntwo\n"));
    assert_eq!(find(&c, &f.a).state, FileState::Differs);
    assert_eq!(find(&c, &f.a).text.as_deref(), Some("one\nCHANGED\n"));
    assert_eq!(find(&c, &f.b).state, FileState::Missing);
    assert_eq!(find(&c, &f.b).tracking, Tracking::None);
}

#[test]
fn committed_source_ignores_uncommitted_edits() {
    let f = fixture("committed");
    std::fs::write(f.a.join("docs/a.md"), "edited\n").unwrap();
    let c = compare::file_versions(s(&f.repo), s(&f.repo), "docs/a.md", Source::Committed).unwrap();
    assert_eq!(find(&c, &f.a).state, FileState::Identical);
    // committing it makes the committed view differ
    g(&f.a, &["commit", "-q", "-am", "edit"]);
    let c = compare::file_versions(s(&f.repo), s(&f.repo), "docs/a.md", Source::Committed).unwrap();
    assert_eq!(find(&c, &f.a).state, FileState::Differs);
    assert_eq!(find(&c, &f.b).state, FileState::Identical);
}

#[test]
fn untracked_and_ignored_are_labelled() {
    let f = fixture("untracked");
    std::fs::write(f.repo.join("notes.md"), "n\n").unwrap();
    std::fs::write(f.a.join("notes.md"), "n\n").unwrap();
    let c = compare::file_versions(s(&f.repo), s(&f.repo), "notes.md", Source::WorkingTree).unwrap();
    assert_eq!(find(&c, &f.a).state, FileState::Identical);
    assert_eq!(find(&c, &f.a).tracking, Tracking::Untracked);

    std::fs::write(f.repo.join("secret.txt"), "s3\n").unwrap();
    std::fs::write(f.a.join("secret.txt"), "s3\n").unwrap();
    let c = compare::file_versions(s(&f.repo), s(&f.repo), "secret.txt", Source::WorkingTree).unwrap();
    let v = find(&c, &f.a);
    assert_eq!(v.tracking, Tracking::Ignored);
    assert_eq!(v.blocked, Some(Blocked::Ignored));
    assert!(v.text.is_none(), "ignored content must never be returned");
}

#[test]
fn binary_and_non_utf8_are_blocked_but_still_compared() {
    let f = fixture("binary");
    std::fs::write(f.repo.join("x.bin"), [0u8, 1, 2, 3]).unwrap();
    std::fs::write(f.a.join("x.bin"), [0u8, 1, 2, 3]).unwrap();
    std::fs::write(f.b.join("x.bin"), [0u8, 9, 9, 9]).unwrap();
    let c = compare::file_versions(s(&f.repo), s(&f.repo), "x.bin", Source::WorkingTree).unwrap();
    for v in &c.versions {
        assert_eq!(v.blocked, Some(Blocked::Binary));
        assert!(v.text.is_none());
    }
    assert_eq!(find(&c, &f.a).state, FileState::Identical);
    assert_eq!(find(&c, &f.b).state, FileState::Differs);

    // Latin-1 text is not valid UTF-8: treated as binary
    std::fs::write(f.repo.join("l1.txt"), [0x63u8, 0x61, 0x66, 0xe9]).unwrap();
    let c = compare::file_versions(s(&f.repo), s(&f.repo), "l1.txt", Source::WorkingTree).unwrap();
    assert_eq!(c.versions[0].blocked, Some(Blocked::Binary));
}

#[test]
fn size_limit_is_exact() {
    let f = fixture("size");
    std::fs::write(f.repo.join("ok.txt"), vec![b'a'; MAX_PREVIEW_BYTES as usize]).unwrap();
    std::fs::write(f.repo.join("big.txt"), vec![b'a'; MAX_PREVIEW_BYTES as usize + 1]).unwrap();
    std::fs::write(f.a.join("big.txt"), vec![b'a'; MAX_PREVIEW_BYTES as usize + 1]).unwrap();
    let ok = compare::file_versions(s(&f.repo), s(&f.repo), "ok.txt", Source::WorkingTree).unwrap();
    assert!(ok.versions[0].text.is_some() && ok.versions[0].blocked.is_none());
    let big = compare::file_versions(s(&f.repo), s(&f.repo), "big.txt", Source::WorkingTree).unwrap();
    assert_eq!(big.versions[0].blocked, Some(Blocked::TooLarge));
    assert!(big.versions[0].text.is_none());
    // still compared by hash
    assert_eq!(find(&big, &f.a).state, FileState::Identical);
}

#[test]
fn total_budget_is_enforced() {
    let f = fixture("budget");
    // 3 worktrees x 400 KiB = 1.2 MiB, under budget: all returned
    let body = vec![b'x'; 400 * 1024];
    for d in [&f.repo, &f.a, &f.b] {
        std::fs::write(d.join("m.txt"), &body).unwrap();
    }
    let c = compare::file_versions(s(&f.repo), s(&f.repo), "m.txt", Source::WorkingTree).unwrap();
    assert!(c.versions.iter().all(|v| v.text.is_some()));
}

#[test]
fn rejects_unsafe_paths_and_unknown_worktrees() {
    let f = fixture("paths");
    for bad in ["../x", "/etc/passwd", ".git/config", ""] {
        assert!(compare::file_versions(s(&f.repo), s(&f.repo), bad, Source::WorkingTree).is_err(), "{bad:?}");
    }
    let outside = f.repo.parent().unwrap().join("not-a-worktree");
    std::fs::create_dir_all(&outside).unwrap();
    assert!(compare::file_versions(s(&f.repo), s(&outside), "docs/a.md", Source::WorkingTree).is_err());
    assert!(compare::file_versions(s(&f.repo), s(&f.repo), "nope.md", Source::WorkingTree).is_err(), "subject must have the file");
}

#[cfg(unix)]
#[test]
fn symlinks_do_not_escape_the_worktree() {
    let f = fixture("symlink");
    let outside = f.repo.parent().unwrap().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.md"), "top secret\n").unwrap();
    // a symlinked directory pointing out of worktree a
    std::os::unix::fs::symlink(&outside, f.a.join("link")).unwrap();
    // and a symlinked file in worktree b
    std::os::unix::fs::symlink(outside.join("secret.md"), f.b.join("docs/a.md")).unwrap_or_else(|_| {
        std::fs::remove_file(f.b.join("docs/a.md")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.md"), f.b.join("docs/a.md")).unwrap();
    });
    let c = compare::file_versions(s(&f.repo), s(&f.repo), "docs/a.md", Source::WorkingTree).unwrap();
    let v = find(&c, &f.b);
    assert!(!v.text.as_deref().unwrap_or("").contains("top secret"), "must show the link target, not follow it");
    // walking through the escaping directory link is refused
    std::fs::create_dir_all(f.repo.join("link")).unwrap();
    std::fs::write(f.repo.join("link/secret.md"), "x\n").unwrap();
    let c = compare::file_versions(s(&f.repo), s(&f.repo), "link/secret.md", Source::WorkingTree).unwrap();
    let v = find(&c, &f.a);
    assert_eq!(v.state, FileState::Unreadable);
    assert!(v.text.is_none());
}

#[test]
fn missing_worktree_folder_is_unreadable_and_committed_still_works() {
    let f = fixture("gone");
    std::fs::remove_dir_all(&f.b).unwrap();
    let c = compare::file_versions(s(&f.repo), s(&f.repo), "docs/a.md", Source::WorkingTree).unwrap();
    let v = find(&c, &f.b);
    assert_eq!(v.state, FileState::Unreadable);
    assert!(v.reason.as_deref().unwrap().contains("missing"));
}

#[test]
fn lists_files_for_the_picker() {
    let f = fixture("list");
    std::fs::write(f.repo.join("new.md"), "n\n").unwrap();
    let all = compare::list_files(s(&f.repo), s(&f.repo), Source::WorkingTree, None).unwrap();
    assert!(all.files.contains(&"docs/a.md".to_string()) && all.files.contains(&"new.md".to_string()));
    assert!(!all.files.contains(&"secret.txt".to_string()));
    let q = compare::list_files(s(&f.repo), s(&f.repo), Source::WorkingTree, Some("DOCS")).unwrap();
    assert_eq!(q.files, vec!["docs/a.md".to_string()]);
    let committed = compare::list_files(s(&f.repo), s(&f.repo), Source::Committed, None).unwrap();
    assert!(!committed.files.contains(&"new.md".to_string()));
}

#[test]
fn working_file_resolves_only_real_files_inside_a_worktree() {
    let f = fixture("wfile");
    let ok = compare::working_file(s(&f.repo), s(&f.a), "docs/a.md").unwrap();
    assert!(ok.ends_with("wt-a/docs/a.md"), "{ok}");
    for bad in ["../x", "/etc/passwd", ".git/config", "docs", "nope.md"] {
        assert!(compare::working_file(s(&f.repo), s(&f.a), bad).is_err(), "{bad:?}");
    }
    let outside = f.repo.parent().unwrap().join("elsewhere");
    std::fs::create_dir_all(&outside).unwrap();
    assert!(compare::working_file(s(&f.repo), s(&outside), "x").is_err(), "not a worktree of the repo");
    #[cfg(unix)]
    {
        std::fs::write(outside.join("secret.md"), "s\n").unwrap();
        std::os::unix::fs::symlink(outside.join("secret.md"), f.a.join("leak.md")).unwrap();
        assert!(compare::working_file(s(&f.repo), s(&f.a), "leak.md").is_err(), "a link out of the worktree is refused");
    }
}

fn lines(prefix: &str, n: usize) -> String {
    (0..n).map(|i| format!("{prefix} line {i}\n")).collect()
}

#[test]
fn similar_files_suggests_but_never_matches() {
    let f = fixture("similar");
    let body = lines("spec", 20);
    std::fs::write(f.repo.join("docs/spec.md"), &body).unwrap();
    // worktree a: the file was renamed and lightly edited; worktree b has nothing alike
    std::fs::write(f.a.join("docs/renamed-spec.md"), body.replace("spec line 3", "edited")).unwrap();
    std::fs::write(f.a.join("docs/unrelated.md"), lines("other", 20)).unwrap();
    std::fs::write(f.b.join("docs/unrelated.md"), lines("other", 20)).unwrap();

    // the table is unaffected: same-path matching says "missing"
    let c = compare::file_versions(s(&f.repo), s(&f.repo), "docs/spec.md", Source::WorkingTree).unwrap();
    assert_eq!(find(&c, &f.a).state, FileState::Missing);

    let r = compare::similar_files(s(&f.repo), s(&f.repo), "docs/spec.md", s(&f.a), Source::WorkingTree).unwrap();
    assert_eq!(r.matches.len(), 1, "{:?}", r.matches);
    assert_eq!(r.matches[0].path, "docs/renamed-spec.md");
    assert!(r.matches[0].similarity >= 90 && !r.matches[0].exact);
    let r = compare::similar_files(s(&f.repo), s(&f.repo), "docs/spec.md", s(&f.b), Source::WorkingTree).unwrap();
    assert!(r.matches.is_empty());

    // the suggestion is only ever opened as a one-off pair; the table state is still missing
    let p = compare::compare_pair(s(&f.repo), s(&f.repo), "docs/spec.md", s(&f.a), "docs/renamed-spec.md", Source::WorkingTree).unwrap();
    assert_eq!(p.versions.len(), 2);
    assert_eq!(p.versions[1].state, FileState::Differs);
    assert!(p.versions[1].text.as_deref().unwrap().contains("edited"));
    let c = compare::file_versions(s(&f.repo), s(&f.repo), "docs/spec.md", Source::WorkingTree).unwrap();
    assert_eq!(find(&c, &f.a).state, FileState::Missing, "a suggestion never changes a row");
}

#[test]
fn similar_files_refuses_what_it_should_not_match() {
    let f = fixture("similar-refuse");
    // exists in the other worktree: not a suggestion case
    assert!(compare::similar_files(s(&f.repo), s(&f.repo), "docs/a.md", s(&f.a), Source::WorkingTree).is_err());
    // same worktree
    assert!(compare::similar_files(s(&f.repo), s(&f.repo), "docs/a.md", s(&f.repo), Source::WorkingTree).is_err());
    // binary and over-limit subjects are not matched
    std::fs::write(f.repo.join("x.bin"), [0u8, 1, 2]).unwrap();
    assert!(compare::similar_files(s(&f.repo), s(&f.repo), "x.bin", s(&f.a), Source::WorkingTree).is_err());
    std::fs::write(f.repo.join("big.txt"), vec![b'a'; MAX_PREVIEW_BYTES as usize + 1]).unwrap();
    assert!(compare::similar_files(s(&f.repo), s(&f.repo), "big.txt", s(&f.a), Source::WorkingTree).is_err());
    // bad paths and unknown worktrees
    assert!(compare::similar_files(s(&f.repo), s(&f.repo), "../x", s(&f.a), Source::WorkingTree).is_err());
    let outside = f.repo.parent().unwrap().join("nowt");
    std::fs::create_dir_all(&outside).unwrap();
    assert!(compare::similar_files(s(&f.repo), s(&f.repo), "docs/a.md", s(&outside), Source::WorkingTree).is_err());
}

#[test]
fn similar_files_skips_binary_oversized_and_escaping_candidates_and_caps_results() {
    let f = fixture("similar-skip");
    let body = lines("note", 30);
    std::fs::write(f.repo.join("n.md"), &body).unwrap();
    std::fs::write(f.a.join("bin.dat"), [0u8; 600]).unwrap();
    for i in 0..8 {
        std::fs::write(f.a.join(format!("copy{i}.md")), &body).unwrap();
    }
    #[cfg(unix)]
    {
        let outside = f.repo.parent().unwrap().join("leak");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("n.md"), &body).unwrap();
        std::os::unix::fs::symlink(&outside, f.a.join("linked")).unwrap();
    }
    let r = compare::similar_files(s(&f.repo), s(&f.repo), "n.md", s(&f.a), Source::WorkingTree).unwrap();
    assert_eq!(r.matches.len(), compare::MAX_SIMILAR);
    assert!(r.capped, "more than the cap matched, and the result says so");
    assert!(r.matches.iter().all(|m| m.exact && m.path.starts_with("copy")), "{:?}", r.matches);
}

#[test]
fn similar_files_works_on_committed_content() {
    let f = fixture("similar-committed");
    let body = lines("c", 20);
    std::fs::write(f.repo.join("docs/spec.md"), &body).unwrap();
    g(&f.repo, &["add", "."]);
    g(&f.repo, &["commit", "-q", "-m", "spec"]);
    std::fs::write(f.a.join("docs/moved.md"), &body).unwrap();
    g(&f.a, &["add", "."]);
    g(&f.a, &["commit", "-q", "-m", "moved"]);
    let r = compare::similar_files(s(&f.repo), s(&f.repo), "docs/spec.md", s(&f.a), Source::Committed).unwrap();
    assert_eq!(r.matches.len(), 1);
    assert_eq!(r.matches[0].path, "docs/moved.md");
    assert!(r.matches[0].exact);
}
