//! Read-only evidence for "is the work on this branch already on the default branch?".
//!
//! `branch_evidence` answers it from git alone: whether the branch tip is an ancestor of the default branch, which unique commits have a
//! patch-equivalent commit there (`git cherry`), and, for every file the branch changed since the merge-base, whether the default branch holds
//! the same blob today. A human or Claude can decide a cleanup from it without a shell. Nothing here writes to the repository or runs a
//! program the repository configures. Whether a file is the same on both sides is decided from object ids alone; blob contents are read
//! only as raw objects, by `git cherry` (patch ids) and `--numstat` (line counts), never through a clean/smudge filter, textconv or
//! external diff. Missing objects are never fetched: in a partial clone a lazy fetch would be a network call through whatever transport
//! (and `core.sshCommand`) the repository configures, so `GIT_NO_LAZY_FETCH` is set and a missing blob fails the call instead. The verdict
//! fails closed: any git failure, a missing branch or default branch, or a partial clone gives
//! `Verdict::Unknown`. History that is merely unusual (merge commits, unrelated histories, several merge-bases, empty commits) is not
//! `Unknown`: the rules that cannot be trusted there are skipped, so the verdict is `PartlyOnDefault` or `UniqueWork` unless another rule
//! still proves it. Nothing ever guesses toward `AllOnDefault`.
//!
//! With the `pr-merge-check` feature, `branch_evidence_with_pr` also asks GitHub, through the same lookup as
//! `actions::delete_branch_merged_by_pr`, for a merged pull request whose head commit is the branch tip. Without it no network call is made.

use crate::git;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// Most commits returned in `BranchEvidence::commits`; the verdict is still computed over every unique commit.
pub const MAX_COMMITS: usize = 500;
/// Most files returned in `BranchEvidence::files`; the verdict is still computed over every changed file.
pub const MAX_FILES: usize = 2000;

const GIT_TIMEOUT: Duration = Duration::from_secs(60);
/// Most bytes of standard output read from one git call. The repository can be untrusted, and a huge tree diff would otherwise be held
/// in memory whole before any cap applies; past this the call fails and the verdict is `Unknown`.
const MAX_GIT_OUTPUT: usize = 64 * 1024 * 1024;

thread_local! {
    /// `MAX_GIT_OUTPUT`, lowered by unit tests only, so the limit can be exercised without generating 64 MiB of output.
    static OUTPUT_LIMIT: std::cell::Cell<usize> = const { std::cell::Cell::new(MAX_GIT_OUTPUT) };
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CommitEvidence {
    /// Full commit id.
    pub sha: String,
    /// First line of the message (lossy UTF-8, for display only).
    pub subject: String,
    pub is_merge: bool,
    /// A patch-equivalent commit exists on the default branch (`git cherry` marks it `-`). Always false for a merge commit, which
    /// `git cherry` cannot judge.
    pub applied: bool,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FileEvidence {
    /// Path relative to the repository root (lossy UTF-8, for display only).
    pub path: String,
    /// `A` added, `M` modified, `D` deleted, `T` type changed, relative to the merge-base (renames are reported as `D` plus `A`).
    pub change: String,
    /// The blob (and mode) at the branch tip equals the one on the default branch today, or the file is absent from both.
    pub identical_on_default: bool,
    /// Lines added and removed since the merge-base; `None` for a binary file.
    pub added: Option<u64>,
    pub removed: Option<u64>,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Verdict {
    /// Everything on the branch is on the default branch; `reasons` names the rule that proved it.
    AllOnDefault,
    /// Some commits or files are on the default branch, some are not.
    PartlyOnDefault,
    /// The branch has unique commits and none of them, nor any changed file, is on the default branch.
    UniqueWork,
    /// Could not be decided; `reasons` says why.
    Unknown,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PrEvidence {
    pub number: u64,
    /// The branch the pull request was merged into.
    pub base: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BranchEvidence {
    pub branch: String,
    /// Full commit id of the branch tip; empty when the branch could not be read.
    pub tip: String,
    /// Name of the default branch; empty when it could not be determined.
    pub default_branch: String,
    /// The ref the branch was compared with: `origin/<default>` when that remote-tracking branch exists, else the local `<default>`.
    pub compared_with: String,
    pub merge_base: Option<String>,
    pub is_ancestor_of_default: bool,
    /// Unique commits (not reachable from the default branch), newest first, at most `MAX_COMMITS`.
    pub commits: Vec<CommitEvidence>,
    pub commits_truncated: bool,
    /// Files the branch changed since the merge-base, sorted by path, at most `MAX_FILES`.
    pub files: Vec<FileEvidence>,
    pub files_truncated: bool,
    pub merged_pr: Option<PrEvidence>,
    pub verdict: Verdict,
    pub reasons: Vec<String>,
}

/// Counts over the full sets (not the truncated lists) that the verdict is computed from.
#[derive(Default)]
struct Facts {
    /// A git call failed or the input could not be resolved: the verdict is `Unknown`.
    failed: bool,
    unique: u64,
    merges: u64,
    /// Unique non-merge commits that change no file at all. The net file diff cannot account for them, so the content-identical proof is refused.
    empty_commits: u64,
    cherry_total: u64,
    cherry_applied: u64,
    merge_bases: usize,
    changed_files: u64,
    identical_files: u64,
    /// The branch changes a submodule pointer (a gitlink, mode 160000). `git cherry` cannot be trusted then: a repository's
    /// `submodule.<name>.ignore` hides the change from its patch ids, so the commit looks empty and matches any empty commit upstream.
    gitlinks: bool,
}

// ------------------------------------------------------------------ git ----

struct Out {
    ok: bool,
    stdout: Vec<u8>,
    stderr: String,
}

/// One read-only git call through the crate's hardened command (fsmonitor and hooks off, no prompts, no optional locks), with replace
/// refs ignored so the commits compared are the real objects, and with lazy fetching off so a partial clone never reaches its promisor
/// remote (a network call, through a transport the repository may configure); a missing object fails the call instead. Output past
/// `MAX_GIT_OUTPUT` bytes fails the call.
fn git_out(repo: &str, args: &[&str]) -> Result<Out, String> {
    let mut c = git::command(repo, true);
    c.env("GIT_NO_REPLACE_OBJECTS", "1").env("GIT_NO_LAZY_FETCH", "1").args(args);
    let o = git::exec_raw_limited(c, GIT_TIMEOUT, OUTPUT_LIMIT.with(|l| l.get())).map_err(|e| format!("git {} failed: {e}", args.first().copied().unwrap_or("")))?;
    Ok(Out { ok: o.ok, stdout: o.stdout, stderr: String::from_utf8_lossy(&o.stderr).trim().to_string() })
}

fn git_ok(repo: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let o = git_out(repo, args)?;
    if o.ok {
        Ok(o.stdout)
    } else {
        Err(format!("git {} failed: {}", args.first().copied().unwrap_or(""), o.stderr))
    }
}

fn git_text(repo: &str, args: &[&str]) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&git_ok(repo, args)?).trim().to_string())
}

fn git_count(repo: &str, args: &[&str]) -> Result<u64, String> {
    let t = git_text(repo, args)?;
    t.parse().map_err(|_| format!("unexpected output from git {}: {t:?}", args.first().copied().unwrap_or("")))
}

/// The object id an exact, fully qualified ref points at, or None if there is no such ref. `show-ref --verify` matches only the full
/// name, unlike `rev-parse`, which would also try `refs/heads/refs/heads/<name>` and friends.
fn exact_ref(repo: &str, full: &str) -> Result<Option<String>, String> {
    let o = git_out(repo, &["show-ref", "--verify", "--hash", full])?;
    if !o.ok {
        // only "not a valid ref" means missing; anything else (not a repository, a broken ref store) is a failure to report
        if o.stderr.contains("not a valid ref") {
            return Ok(None);
        }
        return Err(format!("git show-ref failed for {full}: {}", o.stderr));
    }
    let oid = String::from_utf8_lossy(&o.stdout).trim().to_string();
    if oid.len() < 40 || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("unexpected output from git show-ref for {full}"));
    }
    Ok(Some(oid))
}

fn is_commit(repo: &str, oid: &str) -> Result<bool, String> {
    Ok(git_text(repo, &["cat-file", "-t", oid])? == "commit")
}

/// NUL-separated fields, dropping the empty one after the final terminator.
fn nul_fields(b: &[u8]) -> Vec<&[u8]> {
    let mut v: Vec<&[u8]> = b.split(|c| *c == 0).collect();
    if v.last().is_some_and(|l| l.is_empty()) {
        v.pop();
    }
    v
}

// ----------------------------------------------------------- validation ----

/// Refuse names that could be read as an option or that carry control characters, before anything runs.
fn validate_branch_chars(branch: &str) -> Result<(), String> {
    if branch.is_empty() {
        return Err("branch name is empty".into());
    }
    if branch.starts_with('-') {
        return Err("refusing a branch name that looks like an option".into());
    }
    if branch.chars().any(|c| c.is_control()) {
        return Err("refusing a branch name with control characters".into());
    }
    Ok(())
}

// ------------------------------------------------------------- evidence ----

impl BranchEvidence {
    fn empty(branch: &str) -> Self {
        BranchEvidence {
            branch: branch.to_string(),
            tip: String::new(),
            default_branch: String::new(),
            compared_with: String::new(),
            merge_base: None,
            is_ancestor_of_default: false,
            commits: Vec::new(),
            commits_truncated: false,
            files: Vec::new(),
            files_truncated: false,
            merged_pr: None,
            verdict: Verdict::Unknown,
            reasons: Vec::new(),
        }
    }
}

/// Evidence for whether the work on the local branch `branch` is already on the default branch. Read-only; no network call.
///
/// Returns `Err` only for a branch argument that is not a valid branch name (empty, option-like, control characters, or rejected by
/// `git check-ref-format`). Everything else, including a branch that does not exist, a repository without a default branch, an empty
/// repository or a failing git call, is `Ok` with `Verdict::Unknown` and the cause in `reasons`.
pub fn branch_evidence(repo: &str, branch: &str) -> Result<BranchEvidence, String> {
    let (mut ev, f) = gather(repo, branch)?;
    decide(&mut ev, &f, false);
    Ok(ev)
}

/// `branch_evidence`, plus a look at GitHub (through `gh`) for a merged pull request from the branch into the default branch whose head
/// commit equals the full local tip. A failed lookup never hides the git evidence: the git-only verdict is returned with the cause in
/// `reasons`.
#[cfg(feature = "pr-merge-check")]
pub fn branch_evidence_with_pr(repo: &str, branch: &str) -> Result<BranchEvidence, String> {
    branch_evidence_with_lookup(repo, branch, &crate::prmerge::lookup_gh)
}

/// The lookup is a parameter only so tests can stand in for GitHub. It is private, so no caller can supply its own evidence.
#[cfg(feature = "pr-merge-check")]
fn branch_evidence_with_lookup(repo: &str, branch: &str, lookup: &crate::prmerge::Lookup<'_>) -> Result<BranchEvidence, String> {
    let (mut ev, f) = gather(repo, branch)?;
    let mut proved = false;
    if !f.failed {
        match lookup(repo, branch) {
            Ok(prs) => match crate::prmerge::proves(&prs, &ev.tip, &ev.default_branch) {
                Some(p) => {
                    ev.merged_pr = Some(PrEvidence { number: p.number, base: p.base_ref_name.clone() });
                    proved = true;
                }
                None if prs.is_empty() => ev.reasons.push("GitHub lists no merged pull request from this branch".into()),
                None => ev.reasons.push(format!(
                    "GitHub lists {} merged pull request(s) from this branch, but none whose head commit is the current tip and whose base is {}",
                    prs.len(),
                    ev.default_branch
                )),
            },
            Err(e) => ev.reasons.push(format!("{e}; the verdict uses git evidence only")),
        }
    }
    decide(&mut ev, &f, proved);
    Ok(ev)
}

fn gather(repo: &str, branch: &str) -> Result<(BranchEvidence, Facts), String> {
    validate_branch_chars(branch)?;
    let mut ev = BranchEvidence::empty(branch);
    let mut f = Facts::default();
    let full = format!("refs/heads/{branch}");
    match git_out(repo, &["check-ref-format", &full]) {
        Ok(o) if o.ok => {}
        // check-ref-format says nothing when it rejects a name; anything on stderr is git failing for another reason (no such folder, ...)
        Ok(o) if o.stderr.is_empty() => return Err(format!("{branch:?} is not a valid branch name")),
        Ok(o) => {
            ev.reasons.push(format!("git failed: {}", o.stderr));
            f.failed = true;
            return Ok((ev, f));
        }
        Err(e) => {
            ev.reasons.push(e);
            f.failed = true;
            return Ok((ev, f));
        }
    }
    if let Err(e) = fill(repo, &full, &mut ev, &mut f) {
        ev.reasons.push(e);
        f.failed = true;
    }
    Ok((ev, f))
}

fn fill(repo: &str, full: &str, ev: &mut BranchEvidence, f: &mut Facts) -> Result<(), String> {
    // This comes before any object lookup (`cat-file -t` on a missing commit would already lazy-fetch on a git without GIT_NO_LAZY_FETCH).
    // A partial clone can fetch a missing object from its promisor remote through a transport the repository chooses. GIT_NO_LAZY_FETCH
    // stops that only on git 2.44 and later, so on any version a repository that has a promisor remote is simply not inspected.
    let promisor = git_out(repo, &["config", "--get-regexp", r"^(remote\..*\.promisor|extensions\.partialclone)$"])?;
    if promisor.ok || !promisor.stdout.is_empty() {
        return Err("this is a partial clone (it has a promisor remote), so a missing object could trigger a fetch; no evidence is given".into());
    }
    let tip = exact_ref(repo, full)?.ok_or_else(|| format!("no local branch named {:?}", ev.branch))?;
    if !is_commit(repo, &tip)? {
        return Err(format!("the branch tip {tip} is not a commit"));
    }
    ev.tip = tip.clone();

    let default = git::default_branch_name(repo)?;
    ev.default_branch = default.clone();
    let (def, compared_with) = match exact_ref(repo, &format!("refs/remotes/origin/{default}"))? {
        Some(oid) => (oid, format!("origin/{default}")),
        None => match exact_ref(repo, &format!("refs/heads/{default}"))? {
            Some(oid) => (oid, default.clone()),
            None => return Err(format!("the default branch {default:?} does not exist locally or as origin/{default}")),
        },
    };
    if !is_commit(repo, &def)? {
        return Err(format!("{compared_with} does not point at a commit"));
    }
    ev.compared_with = compared_with.clone();
    // ref lookup ignores case on Windows and macOS (a loose refs/heads/main answers to "Main"), so the guard must too
    if ev.branch.eq_ignore_ascii_case(&default) {
        // comparing the default branch with itself would always say "all on default", which must never read as safe to delete
        return Err(format!("{} is the default branch; evidence is only given for other branches", ev.branch));
    }
    if git_text(repo, &["rev-parse", "--is-shallow-repository"])? == "true" {
        ev.reasons.push("shallow clone: history is incomplete, so fewer commits may be recognised as already on the default branch".into());
    }

    let range = format!("{def}..{tip}");
    f.unique = git_count(repo, &["rev-list", "--count", &range])?;
    ev.is_ancestor_of_default = f.unique == 0;
    f.merges = git_count(repo, &["rev-list", "--merges", "--count", &range])?;
    // with a pathspec that matches everything, history simplification drops commits that change no file
    let touching = git_count(repo, &["rev-list", "--no-merges", "--full-history", "--count", &range, "--", ":(top)"])?;
    f.empty_commits = f.unique.saturating_sub(f.merges).saturating_sub(touching);

    // merge-base exits 1 with no output when the histories share nothing
    let mb = git_out(repo, &["merge-base", "--all", &tip, &def])?;
    let bases: Vec<String> = if mb.ok {
        String::from_utf8_lossy(&mb.stdout).split_whitespace().map(str::to_string).collect()
    } else if mb.stdout.is_empty() && mb.stderr.is_empty() {
        Vec::new()
    } else {
        return Err(format!("git merge-base failed: {}", mb.stderr));
    };
    f.merge_bases = bases.len();
    ev.merge_base = bases.first().cloned();

    // `git cherry` lists non-merge commits only: `-` has a patch-equivalent upstream, `+` does not
    let mut applied: HashMap<String, bool> = HashMap::new();
    if f.unique > 0 {
        for line in String::from_utf8_lossy(&git_ok(repo, &["cherry", &def, &tip])?).lines().filter(|l| !l.trim().is_empty()) {
            let (mark, sha) = line.split_once(' ').ok_or_else(|| format!("unexpected output from git cherry: {line:?}"))?;
            let is_applied = match mark {
                "-" => true,
                "+" => false,
                _ => return Err(format!("unexpected output from git cherry: {line:?}")),
            };
            f.cherry_total += 1;
            f.cherry_applied += u64::from(is_applied);
            applied.insert(sha.trim().to_string(), is_applied);
        }
    }

    // the listing itself stops at the cap; the counts above cover every commit
    if f.unique > 0 {
        let max = format!("--max-count={}", MAX_COMMITS);
        let out = git_ok(repo, &["rev-list", &max, "--no-commit-header", "--format=%H%x1f%P%x1f%s", &range])?;
        for line in out.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            let mut parts = line.splitn(3, |b| *b == 0x1f);
            let sha = String::from_utf8_lossy(parts.next().unwrap_or_default()).into_owned();
            let parents = parts.next().ok_or("unexpected output from git rev-list")?;
            let subject = String::from_utf8_lossy(parts.next().unwrap_or_default()).into_owned();
            let is_merge = parents.split(|b| *b == b' ').filter(|p| !p.is_empty()).count() > 1;
            let applied = !is_merge && applied.get(&sha).copied().unwrap_or(false);
            ev.commits.push(CommitEvidence { sha, subject, is_merge, applied });
        }
        if f.unique > MAX_COMMITS as u64 {
            ev.commits_truncated = true;
            ev.reasons.push(format!("{} unique commits; only the newest {MAX_COMMITS} are listed (the verdict covers all of them)", f.unique));
        }
    }

    match bases.first() {
        Some(base) => files(repo, base, &tip, &def, ev, f)?,
        None => ev.reasons.push(format!("the branch shares no history with {compared_with}; changed files cannot be listed")),
    }
    // with a criss-cross history, look for submodule changes against every merge-base, not only the one the files are listed against
    for base in bases.iter().skip(1) {
        let raw = git_ok(repo, &["diff-tree", "-r", "-z", "--no-renames", "--ignore-submodules=none", "--raw", "--no-abbrev", base, &tip])?;
        f.gitlinks |= nul_fields(&raw).iter().any(|m| is_gitlink_meta(m));
    }
    Ok(())
}

/// Whether a `diff-tree --raw` meta field (":<old mode> <new mode> ...") has a gitlink on either side.
fn is_gitlink_meta(meta: &[u8]) -> bool {
    meta.starts_with(b":") && meta[1..].split(|b| *b == b' ').take(2).any(|m| m == b"160000")
}

/// Files changed from `base` to `tip`, each marked identical when the tip and the default branch hold the same object at that path. Only
/// tree entries are compared (`diff-tree` between commits), so no file content is read and no filter or textconv runs.
fn files(repo: &str, base: &str, tip: &str, def: &str, ev: &mut BranchEvidence, f: &mut Facts) -> Result<(), String> {
    // --ignore-submodules=none: the repository's own `submodule.<name>.ignore` would otherwise hide a changed submodule pointer
    const DIFF: [&str; 8] = ["diff-tree", "-r", "-z", "--no-renames", "--no-ext-diff", "--no-textconv", "--no-color", "--ignore-submodules=none"];
    let with = |extra: &[&str], a: &str, b: &str| -> Result<Vec<u8>, String> {
        let mut args: Vec<&str> = DIFF.to_vec();
        args.extend_from_slice(extra);
        args.extend_from_slice(&[a, b]);
        git_ok(repo, &args)
    };

    // ":<mode> <mode> <oid> <oid> <status>\0<path>\0" per file
    let raw = with(&["--raw", "--no-abbrev"], base, tip)?;
    let fields = nul_fields(&raw);
    if !fields.len().is_multiple_of(2) {
        return Err("unexpected output from git diff-tree --raw".into());
    }
    let mut changed: Vec<(Vec<u8>, String)> = Vec::new();
    for pair in fields.chunks(2) {
        let meta = String::from_utf8_lossy(pair[0]);
        if !meta.starts_with(':') {
            return Err("unexpected output from git diff-tree --raw".into());
        }
        f.gitlinks |= is_gitlink_meta(pair[0]);
        let status = meta.split_whitespace().last().unwrap_or_default().chars().next().unwrap_or('?').to_string();
        changed.push((pair[1].to_vec(), status));
    }

    // "<added>\t<removed>\t<path>\0" per file; "-\t-\t" for a binary file
    let mut stats: HashMap<Vec<u8>, (Option<u64>, Option<u64>)> = HashMap::new();
    for rec in nul_fields(&with(&["--numstat"], base, tip)?) {
        let mut it = rec.splitn(3, |b| *b == b'\t');
        let (Some(a), Some(r), Some(path)) = (it.next(), it.next(), it.next()) else {
            return Err("unexpected output from git diff-tree --numstat".into());
        };
        let num = |b: &[u8]| std::str::from_utf8(b).ok().and_then(|s| s.parse::<u64>().ok());
        stats.insert(path.to_vec(), (num(a), num(r)));
    }

    // paths where the tip and the default branch differ today, compared as raw bytes (never through the lossy display string)
    let differ: HashSet<Vec<u8>> = nul_fields(&with(&["--name-only"], tip, def)?).into_iter().map(<[u8]>::to_vec).collect();

    changed.sort_by(|a, b| a.0.cmp(&b.0));
    f.changed_files = changed.len() as u64;
    for (path, status) in changed {
        let identical = !differ.contains(&path);
        f.identical_files += u64::from(identical);
        if ev.files.len() < MAX_FILES {
            let (added, removed) = stats.get(&path).copied().unwrap_or((None, None));
            ev.files.push(FileEvidence { path: String::from_utf8_lossy(&path).into_owned(), change: status, identical_on_default: identical, added, removed });
        }
    }
    if f.changed_files > MAX_FILES as u64 {
        ev.files_truncated = true;
        ev.reasons.push(format!("{} changed files; only the first {MAX_FILES} by path are listed (the verdict covers all of them)", f.changed_files));
    }
    Ok(())
}

/// Set the verdict from the full counts. Every rule that proves `AllOnDefault` is named in `reasons`.
fn decide(ev: &mut BranchEvidence, f: &Facts, pr_proved: bool) {
    if f.failed {
        ev.verdict = Verdict::Unknown;
        return;
    }
    let to = ev.compared_with.clone();
    let mut proofs: Vec<String> = Vec::new();
    if f.unique == 0 {
        proofs.push(format!("ancestor: the branch tip is already in {to}; nothing is unique"));
    } else {
        let cherry_usable = f.merge_bases > 0 && !f.gitlinks;
        if f.gitlinks {
            ev.reasons.push("the branch changes a submodule pointer; patch equivalence is not accepted, because a repository's submodule ignore setting can hide that change from git cherry".into());
        } else if f.merge_bases == 0 {
            ev.reasons.push("the branch shares no history with the default branch; patch equivalence is not accepted".into());
        }
        if cherry_usable && f.merges == 0 && f.cherry_total == f.unique && f.cherry_applied == f.cherry_total {
            proofs.push(format!("patch-equivalent: all {} unique commit(s) have a patch-equivalent commit in {to} (rebase-merge or cherry-pick)", f.unique));
            // patch ids are a known-lossy proof: say so, and say when today's content disagrees with it
            proofs.push(format!(
                "caveat for patch-equivalent: patch ids ignore whitespace changes and do not notice a later revert in {to}, so check the files list"
            ));
            let differing = f.changed_files.saturating_sub(f.identical_files);
            if differing > 0 {
                proofs.push(format!(
                    "caveat for patch-equivalent: {differing} of {} changed file(s) differ from {to} today (a later change there, a whitespace-only difference or a revert)",
                    f.changed_files
                ));
            }
        }
        if f.merges > 0 {
            ev.reasons.push(format!(
                "the branch has {} merge commit(s) of its own; patch equivalence is never accepted for a range with merges",
                f.merges
            ));
        }
        if f.empty_commits > 0 {
            ev.reasons.push(format!(
                "{} unique commit(s) change no file, so the file comparison cannot show whether they are on the default branch; the content-identical rule is not applied",
                f.empty_commits
            ));
        }
        if f.merge_bases == 1 && f.changed_files > 0 && f.identical_files == f.changed_files && f.empty_commits == 0 {
            proofs.push(format!("content-identical: every one of the {} file(s) the branch changed is identical in {to} (e.g. squash-merged)", f.changed_files));
        } else if f.merge_bases > 1 {
            ev.reasons.push("the branch and the default branch have more than one merge-base; the content-identical rule is not applied".into());
        } else if f.merge_bases == 1 && f.changed_files == 0 {
            ev.reasons.push("the branch's commits change no file in total; the content-identical rule needs at least one changed file".into());
        }
        if pr_proved {
            if let Some(p) = &ev.merged_pr {
                proofs.push(format!("merged pull request: #{} was merged into {} with the current tip as its head commit", p.number, p.base));
            }
        }
    }
    if !proofs.is_empty() {
        ev.verdict = Verdict::AllOnDefault;
        ev.reasons.extend(proofs);
        return;
    }
    let differing = f.changed_files.saturating_sub(f.identical_files);
    let unapplied = f.unique.saturating_sub(f.cherry_applied);
    ev.reasons.push(format!(
        "{} of {} unique commit(s) have a patch-equivalent in {to}; {differing} of {} changed file(s) differ from {to}",
        f.cherry_applied, f.unique, f.changed_files
    ));
    if f.cherry_applied > 0 || f.identical_files > 0 {
        ev.verdict = Verdict::PartlyOnDefault;
    } else {
        ev.verdict = Verdict::UniqueWork;
        ev.reasons.push(format!("{unapplied} commit(s) exist only on this branch"));
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn git_output_over_the_limit_is_unknown_not_buffered() {
        let repo = std::env::temp_dir().join(format!("wte-evidence-limit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        let g = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
        };
        g(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        g(&["add", "."]);
        g(&["commit", "-q", "-m", "init"]);
        g(&["checkout", "-q", "-b", "feat"]);
        for i in 0..50 {
            std::fs::write(repo.join(format!("a-rather-long-file-name-to-make-the-diff-output-big-{i:03}.txt")), "x\n").unwrap();
        }
        g(&["add", "."]);
        g(&["commit", "-q", "-m", "many files"]);
        let r = repo.to_str().unwrap();

        assert_eq!(branch_evidence(r, "feat").unwrap().verdict, Verdict::UniqueWork, "fine under the normal limit");
        // big enough for the ref and commit lookups, too small for the tree diffs over 50 long paths
        OUTPUT_LIMIT.with(|l| l.set(1024));
        let ev = branch_evidence(r, "feat");
        OUTPUT_LIMIT.with(|l| l.set(MAX_GIT_OUTPUT));
        let ev = ev.unwrap();
        let _ = std::fs::remove_dir_all(&repo);
        assert_eq!(ev.verdict, Verdict::Unknown, "{:?}", ev.reasons);
        assert!(ev.reasons.iter().any(|x| x.contains("larger than 1024 bytes")), "{:?}", ev.reasons);
    }
}

#[cfg(all(test, feature = "pr-merge-check"))]
mod tests {
    use super::*;
    use crate::prmerge::MergedPr;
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

    /// main with one commit; `feat` with one unique commit; main gets a squash of it plus an unrelated change to the same file, so git
    /// alone cannot prove it (the content differs and the patch is not equivalent).
    fn fixture(name: &str) -> PathBuf {
        let repo = std::env::temp_dir().join(format!("wte-evidence-pr-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        g(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        g(&repo, &["add", "."]);
        g(&repo, &["commit", "-q", "-m", "init"]);
        g(&repo, &["checkout", "-q", "-b", "feat"]);
        std::fs::write(repo.join("a.txt"), "one\nfeat\n").unwrap();
        g(&repo, &["commit", "-q", "-am", "feat"]);
        g(&repo, &["checkout", "-q", "main"]);
        std::fs::write(repo.join("a.txt"), "one\nfeat\nlater\n").unwrap();
        g(&repo, &["commit", "-q", "-am", "squash of feat, then edited"]);
        repo
    }

    fn pr(n: u64, oid: &str, base: &str) -> MergedPr {
        MergedPr { number: n, head_ref_oid: oid.into(), base_ref_name: base.into() }
    }

    #[test]
    fn a_merged_pr_with_the_tip_as_head_proves_it() {
        let repo = fixture("proves");
        let r = repo.to_str().unwrap();
        let tip = g(&repo, &["rev-parse", "refs/heads/feat"]);
        assert_eq!(branch_evidence(r, "feat").unwrap().verdict, Verdict::UniqueWork, "git alone cannot prove it");
        let ev = branch_evidence_with_lookup(r, "feat", &|_, b| {
            assert_eq!(b, "feat");
            Ok(vec![pr(9, &tip, "main")])
        })
        .unwrap();
        assert_eq!(ev.verdict, Verdict::AllOnDefault);
        assert_eq!(ev.merged_pr, Some(PrEvidence { number: 9, base: "main".into() }));
        assert!(ev.reasons.iter().any(|r| r.starts_with("merged pull request")), "{:?}", ev.reasons);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn a_pr_with_another_head_or_base_proves_nothing() {
        let repo = fixture("other");
        let r = repo.to_str().unwrap();
        let tip = g(&repo, &["rev-parse", "refs/heads/feat"]);
        let other = g(&repo, &["rev-parse", "refs/heads/main"]);
        let ev = branch_evidence_with_lookup(r, "feat", &|_, _| Ok(vec![pr(1, &other, "main"), pr(2, &tip, "release")])).unwrap();
        assert_eq!(ev.verdict, Verdict::UniqueWork);
        assert!(ev.merged_pr.is_none());
        assert!(ev.reasons.iter().any(|r| r.contains("none whose head commit is the current tip")), "{:?}", ev.reasons);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn a_failed_lookup_keeps_the_git_evidence() {
        let repo = fixture("fails");
        let r = repo.to_str().unwrap();
        let ev = branch_evidence_with_lookup(r, "feat", &|_, _| Err("gh: not logged in".into())).unwrap();
        assert_eq!(ev.verdict, Verdict::UniqueWork);
        assert_eq!(ev.commits.len(), 1);
        assert_eq!(ev.files.len(), 1);
        assert!(ev.reasons.iter().any(|r| r == "gh: not logged in; the verdict uses git evidence only"), "{:?}", ev.reasons);

        // and with a branch that is already merged by git rules, a failed lookup does not downgrade it
        g(&repo, &["branch", "-q", "old", "main~1"]);
        let ev = branch_evidence_with_lookup(r, "old", &|_, _| Err("offline".into())).unwrap();
        assert_eq!(ev.verdict, Verdict::AllOnDefault);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn no_lookup_for_an_unknown_branch_or_a_bad_name() {
        let repo = fixture("nolookup");
        let r = repo.to_str().unwrap();
        let never = |_: &str, _: &str| -> Result<Vec<MergedPr>, String> { panic!("must not ask GitHub") };
        assert_eq!(branch_evidence_with_lookup(r, "missing", &never).unwrap().verdict, Verdict::Unknown);
        assert!(branch_evidence_with_lookup(r, "-D", &never).is_err());
        let _ = std::fs::remove_dir_all(&repo);
    }
}
