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
    code: Option<i32>,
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
    Ok(Out { ok: o.ok, code: o.code, stdout: o.stdout, stderr: String::from_utf8_lossy(&o.stderr).trim().to_string() })
}

/// Whether the repository has a promisor remote. `git config --get-regexp` exits 1 when nothing matches; any other failure (exit 2 or
/// more for a config file it cannot parse, a signal) is an error, so the partial-clone guard fails closed.
fn has_promisor(repo: &str) -> Result<bool, String> {
    let o = git_out(repo, &["config", "--get-regexp", r"^(remote\..*\.promisor|extensions\.partialclone)$"])?;
    promisor_answer(&o)
}

fn promisor_answer(o: &Out) -> Result<bool, String> {
    match (o.ok, o.code) {
        (true, _) => Ok(true),
        (false, Some(1)) if o.stdout.is_empty() && o.stderr.is_empty() => Ok(false),
        _ => Err(format!("could not tell whether this is a partial clone: git config failed: {}", o.stderr)),
    }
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
    let res = exact_ref(repo, &full)
        .and_then(|t| t.ok_or_else(|| format!("no local branch named {branch:?}")))
        .and_then(|tip| fill(repo, &tip, &mut ev, &mut f));
    if let Err(e) = res {
        ev.reasons.push(e);
        f.failed = true;
    }
    Ok((ev, f))
}

/// `gather` for a commit instead of a branch (a worktree with a detached HEAD). `label` is what `BranchEvidence::branch` shows.
fn gather_commit(repo: &str, oid: &str, label: &str) -> (BranchEvidence, Facts) {
    let mut ev = BranchEvidence::empty(label);
    let mut f = Facts::default();
    let res = if (oid.len() == 40 || oid.len() == 64) && oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        fill(repo, oid, &mut ev, &mut f)
    } else {
        Err(format!("{oid:?} is not a full commit id"))
    };
    if let Err(e) = res {
        ev.reasons.push(e);
        f.failed = true;
    }
    (ev, f)
}

fn fill(repo: &str, tip: &str, ev: &mut BranchEvidence, f: &mut Facts) -> Result<(), String> {
    // This comes before any object lookup (`cat-file -t` on a missing commit would already lazy-fetch on a git without GIT_NO_LAZY_FETCH).
    // A partial clone can fetch a missing object from its promisor remote through a transport the repository chooses. GIT_NO_LAZY_FETCH
    // stops that only on git 2.44 and later, so on any version a repository that has a promisor remote is simply not inspected.
    if has_promisor(repo)? {
        return Err("this is a partial clone (it has a promisor remote), so a missing object could trigger a fetch; no evidence is given".into());
    }
    if !is_commit(repo, tip)? {
        return Err(format!("the branch tip {tip} is not a commit"));
    }
    ev.tip = tip.to_string();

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
    let mb = git_out(repo, &["merge-base", "--all", tip, &def])?;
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
        for line in String::from_utf8_lossy(&git_ok(repo, &["cherry", &def, tip])?).lines().filter(|l| !l.trim().is_empty()) {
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
        Some(base) => files(repo, base, tip, &def, ev, f)?,
        None => ev.reasons.push(format!("the branch shares no history with {compared_with}; changed files cannot be listed")),
    }
    // with a criss-cross history, look for submodule changes against every merge-base, not only the one the files are listed against
    for base in bases.iter().skip(1) {
        let raw = git_ok(repo, &["diff-tree", "-r", "-z", "--no-renames", "--ignore-submodules=none", "--raw", "--no-abbrev", base, tip])?;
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

// ============================================================ worktrees ====
//
// "Is this worktree safe to discard, or does it hold work that exists nowhere else?" The worktree must be one git lists for the
// repository; its folder must be that worktree of that repository (not a symlink or junction, not another repository's checkout, not a
// folder whose `.git` points elsewhere); its committed work is judged by the branch rules above, and its uncommitted work is read with
// `git status` run read-only with every configured filter and fsmonitor switched off. Uncommitted work is never compared with the default
// branch, so a dirty worktree is never "superseded".

/// A tracked file with a change in the worktree or the index.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChangedFile {
    /// Path relative to the worktree root (lossy UTF-8, for display only).
    pub path: String,
    /// Two-letter porcelain status (index, worktree), e.g. `" M"`, `"A "`, `" D"`, `"UU"`.
    pub status: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct LocalChanges {
    /// Tracked files with staged or unstaged changes, conflicted files included, sorted by path.
    pub tracked: Vec<ChangedFile>,
    /// Untracked, not ignored files (each file, not just its directory), sorted by path (lossy UTF-8, for display only).
    pub untracked: Vec<String>,
    /// Files with an unresolved merge conflict.
    pub conflicted: usize,
    /// Ignored files and directories; counted, never listed.
    pub ignored_count: usize,
    /// `tracked` and `untracked` together were cut at `MAX_FILES`.
    pub truncated: bool,
    /// How many tracked files have changes, counted before any cut (so it can exceed `tracked.len()`).
    pub tracked_total: usize,
    /// How many untracked, not ignored files there are, counted before any cut.
    pub untracked_total: usize,
}

/// How a reason starts when the worktree's uncommitted work could not be read. What follows it is git's own message, which can name files
/// in the worktree folder; a front end that must not show such names can recognise the reason by this prefix.
pub const CHANGES_UNREADABLE: &str = "could not read the worktree's changes";

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum WorktreeVerdict {
    /// Clean, and every commit is on the default branch. Ignored files are not considered (only counted, with a reason), as git itself
    /// treats them as disposable; check `LocalChanges::ignored_count`.
    Superseded,
    /// Every commit is on the default branch, but uncommitted changes remain (not compared with the default branch).
    SupersededButDirty,
    /// Clean; some of the commits are on the default branch, some are not.
    PartlyOnDefault,
    /// Holds commits, or uncommitted changes, found nowhere else.
    UniqueWork,
    /// Could not be decided; `reasons` says why.
    Unknown,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeEvidence {
    /// The worktree path as git records it.
    pub path: String,
    pub is_main: bool,
    pub branch: Option<String>,
    pub detached: bool,
    /// Full commit id of HEAD as git records it (all zeros for an unborn branch).
    pub head: String,
    /// The lock reason (`"locked"` when none was given).
    pub locked: Option<String>,
    /// Why git considers the worktree prunable.
    pub prunable: Option<String>,
    /// The folder does not exist.
    pub missing: bool,
    /// Evidence for the branch, or for the HEAD commit when detached.
    pub branch_evidence: Option<BranchEvidence>,
    /// `None` when the folder is missing, unreadable or not the worktree it should be.
    pub changes: Option<LocalChanges>,
    pub verdict: WorktreeVerdict,
    pub reasons: Vec<String>,
}

/// Evidence for whether the worktree at `path` can be discarded without losing work. Read-only; no network call.
///
/// Returns `Err` when `path` is not one of the repository's registered worktrees (compared as canonical paths, ignoring letter case on
/// Windows and macOS), when it is a symlink or junction, or when `repo` cannot be read. Everything else is `Ok`, with
/// `WorktreeVerdict::Unknown` and the cause in `reasons` whenever anything could not be established.
pub fn worktree_evidence(repo: &str, path: &str) -> Result<WorktreeEvidence, String> {
    worktree_evidence_by(repo, path, &|b| branch_evidence(repo, b))
}

/// `worktree_evidence`, with the branch evidence from `branch_evidence_with_pr` (asks GitHub through `gh`). A detached HEAD has no branch to
/// look up, so it gets git evidence only.
#[cfg(feature = "pr-merge-check")]
pub fn worktree_evidence_with_pr(repo: &str, path: &str) -> Result<WorktreeEvidence, String> {
    worktree_evidence_with_lookup(repo, path, &crate::prmerge::lookup_gh)
}

/// The lookup is a parameter only so tests can stand in for GitHub. It is private, so no caller can supply its own evidence.
#[cfg(feature = "pr-merge-check")]
fn worktree_evidence_with_lookup(repo: &str, path: &str, lookup: &crate::prmerge::Lookup<'_>) -> Result<WorktreeEvidence, String> {
    worktree_evidence_by(repo, path, &|b| branch_evidence_with_lookup(repo, b, lookup))
}

/// One entry of `git worktree list --porcelain -z`.
struct WtEntry {
    path: std::path::PathBuf,
    head: String,
    branch: Option<String>,
    detached: bool,
    bare: bool,
    locked: Option<String>,
    prunable: Option<String>,
}

/// A path from git's output, byte for byte where the platform allows it (never through a lossy string).
fn path_from_bytes(b: &[u8]) -> Result<std::path::PathBuf, String> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(std::path::PathBuf::from(std::ffi::OsStr::from_bytes(b)))
    }
    #[cfg(not(unix))]
    {
        std::str::from_utf8(b).map(std::path::PathBuf::from).map_err(|_| "git reported a worktree path that is not valid UTF-8".to_string())
    }
}

fn parse_worktrees_z(out: &[u8]) -> Result<Vec<WtEntry>, String> {
    let mut v: Vec<WtEntry> = Vec::new();
    let mut cur: Option<WtEntry> = None;
    // records are NUL-terminated lines; an empty one ends a worktree
    for field in out.split(|b| *b == 0) {
        if field.is_empty() {
            if let Some(w) = cur.take() {
                v.push(w);
            }
            continue;
        }
        if let Some(p) = field.strip_prefix(b"worktree ") {
            if let Some(w) = cur.take() {
                v.push(w);
            }
            cur = Some(WtEntry { path: path_from_bytes(p)?, head: String::new(), branch: None, detached: false, bare: false, locked: None, prunable: None });
            continue;
        }
        let w = cur.as_mut().ok_or("unexpected output from git worktree list")?;
        let text = String::from_utf8_lossy(field);
        if let Some(h) = text.strip_prefix("HEAD ") {
            w.head = h.to_string();
        } else if let Some(b) = field.strip_prefix(b"branch ") {
            // a branch name is only ever used as a ref name, so it must be exact
            let b = std::str::from_utf8(b).map_err(|_| "git reported a branch name that is not valid UTF-8")?;
            w.branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
        } else if text == "detached" {
            w.detached = true;
        } else if text == "bare" {
            w.bare = true;
        } else if text == "locked" {
            w.locked = Some("locked".into());
        } else if let Some(r) = text.strip_prefix("locked ") {
            w.locked = Some(r.to_string());
        } else if text == "prunable" {
            w.prunable = Some("prunable".into());
        } else if let Some(r) = text.strip_prefix("prunable ") {
            w.prunable = Some(r.to_string());
        }
    }
    if let Some(w) = cur.take() {
        v.push(w);
    }
    Ok(v)
}

/// A comparable form of a path: canonical when it exists (symlinks resolved, `\\?\` and separators normalised on Windows), lexical
/// otherwise; letter case folded on Windows and macOS, whose file systems ignore it by default. On other systems the bytes are compared.
fn path_key(p: &std::path::Path) -> std::ffi::OsString {
    let c = std::fs::canonicalize(p).unwrap_or_else(|_| p.components().collect());
    if cfg!(any(windows, target_os = "macos")) {
        let s = c.to_string_lossy();
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s).replace('\\', "/");
        let s = s.trim_end_matches('/');
        std::ffi::OsString::from(s.to_lowercase())
    } else {
        c.into_os_string()
    }
}

/// Timeouts: every git subprocess is bounded by GIT_TIMEOUT and the output limit. The few direct file-system probes made here
/// (lstat, canonicalize, exists, reading a gitdir file) are plain std::fs calls with no timeout of their own; on a stalled network
/// share they block for as long as the operating system lets them.
fn worktree_evidence_by(repo: &str, path: &str, branch_ev: &dyn Fn(&str) -> Result<BranchEvidence, String>) -> Result<WorktreeEvidence, String> {
    if path.is_empty() {
        return Err("worktree path is empty".into());
    }
    // `lstat("link/")` follows the link, so the check must see the name without trailing separators
    let trimmed = path.trim_end_matches(['/', '\\']);
    let given = std::path::Path::new(if trimmed.is_empty() || trimmed.ends_with(':') { path } else { trimmed });
    if git::is_link(given) {
        return Err(format!("refusing {path:?}: it is a symlink or junction, not a worktree folder"));
    }
    let out = git_ok(repo, &["worktree", "list", "--porcelain", "-z"]).map_err(|e| format!("could not list the worktrees of {repo:?}: {e}"))?;
    let entries = parse_worktrees_z(&out)?;
    let want = path_key(given);
    let matches: Vec<usize> = entries.iter().enumerate().filter(|(_, w)| path_key(&w.path) == want).map(|(i, _)| i).collect();
    let idx = match matches[..] {
        [i] => i,
        [] => return Err(format!("{path:?} is not a registered worktree of this repository")),
        // two worktrees that differ only in letter case, on a case-sensitive volume: refuse rather than pick one
        _ => return Err(format!("{path:?} matches more than one registered worktree")),
    };
    let w = &entries[idx];
    if w.bare {
        return Err(format!("{path:?} is the bare repository itself, not a worktree"));
    }
    if git::is_link(&w.path) {
        return Err(format!("refusing {path:?}: the registered worktree folder is a symlink or junction"));
    }
    let common = git_text(repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).map_err(|e| format!("could not read {repo:?}: {e}"))?;

    let mut ev = WorktreeEvidence {
        path: w.path.to_string_lossy().into_owned(),
        is_main: idx == 0,
        branch: w.branch.clone(),
        detached: w.detached,
        head: w.head.clone(),
        locked: w.locked.clone(),
        prunable: w.prunable.clone(),
        // only a confirmed "not found" is missing; a folder that cannot be inspected fails later and gives Unknown for that reason
        missing: matches!(std::fs::symlink_metadata(&w.path), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
        branch_evidence: None,
        changes: None,
        verdict: WorktreeVerdict::Unknown,
        reasons: Vec::new(),
    };
    let mut failed = false;
    let mut in_progress = false;

    // committed work: the branch, or the HEAD commit when detached
    match (&w.branch, w.detached) {
        (Some(b), false) => match branch_ev(b) {
            Ok(be) => ev.branch_evidence = Some(be),
            Err(e) => {
                ev.reasons.push(format!("branch evidence: {e}"));
                failed = true;
            }
        },
        (None, true) => {
            let (mut be, f) = gather_commit(repo, &w.head, "HEAD");
            decide(&mut be, &f, false);
            ev.branch_evidence = Some(be);
        }
        _ => {
            ev.reasons.push("git reports neither a branch nor a detached HEAD for this worktree".into());
            failed = true;
        }
    }

    // uncommitted work, only from a folder proven to be this worktree of this repository
    if ev.missing {
        ev.reasons.push("the worktree folder is missing; its uncommitted work cannot be checked".into());
    } else if let Some(p) = &w.prunable {
        ev.reasons.push(format!("git considers the worktree prunable ({p}); its folder is not inspected"));
    } else {
        match verify_folder(&w.path, &common, idx == 0) {
            Ok((dir, gitdir)) => match local_changes(&dir, &gitdir) {
                Ok(l) => {
                    failed |= !l.blockers.is_empty();
                    in_progress = !l.in_progress.is_empty();
                    ev.reasons.extend(l.blockers);
                    ev.reasons.extend(l.in_progress);
                    ev.reasons.extend(l.notes);
                    ev.changes = Some(l.changes);
                }
                Err(e) => {
                    ev.reasons.push(format!("{CHANGES_UNREADABLE}: {e}"));
                    failed = true;
                }
            },
            Err(e) => {
                ev.reasons.push(e);
                failed = true;
            }
        }
    }

    decide_worktree(&mut ev, failed, in_progress);
    Ok(ev)
}

/// The folder must be the top of a worktree whose common git directory is the repository's: a `.git` file pointing at another repository,
/// a `core.worktree` pointing elsewhere, or a folder that is not a worktree at all (git would find a parent repository) all fail here.
fn verify_folder(dir: &std::path::Path, common: &str, is_main: bool) -> Result<(String, std::path::PathBuf), String> {
    let d = dir.to_str().ok_or("the worktree path is not valid UTF-8; it is not inspected")?;
    let o = git_out(d, &["rev-parse", "--path-format=absolute", "--show-toplevel", "--git-common-dir", "--absolute-git-dir"])?;
    if !o.ok {
        return Err(format!("the worktree folder could not be read as a git worktree: {}", o.stderr));
    }
    let lines: Vec<&[u8]> = o.stdout.split(|b| *b == b'\n').filter(|l| !l.is_empty()).collect();
    let [top, wt_common, gitdir] = lines[..] else {
        return Err("unexpected output from git rev-parse".into());
    };
    let top = path_from_bytes(top)?;
    if path_key(&top) != path_key(dir) {
        return Err(format!("the folder is not the top of this worktree (git finds the worktree at {:?}); it is not inspected", top.to_string_lossy()));
    }
    if path_key(&path_from_bytes(wt_common)?) != path_key(std::path::Path::new(common)) {
        return Err("the folder holds a checkout of another repository; it is not inspected".into());
    }
    // and it must be this worktree, not another worktree of the same repository whose `.git` was copied or swapped in: the main checkout
    // uses the common directory itself; a linked worktree uses `<common>/worktrees/<id>`, whose `gitdir` file names this folder's `.git`
    let gitdir = path_from_bytes(gitdir)?;
    let common_key = path_key(std::path::Path::new(common));
    let own = if is_main {
        path_key(&gitdir) == common_key
    } else {
        let back = std::fs::read(gitdir.join("gitdir")).ok().map(|b| b.strip_suffix(b"\n").map(<[u8]>::to_vec).unwrap_or(b));
        let back = back.map(|b| b.strip_suffix(b"\r").map(<[u8]>::to_vec).unwrap_or(b));
        gitdir.parent().and_then(|p| p.parent()).is_some_and(|c| path_key(c) == common_key)
            && gitdir.parent().and_then(|p| p.file_name()).is_some_and(|n| n == "worktrees")
            // `worktree.useRelativePaths` stores it relative to the administrative directory
            && back.and_then(|b| path_from_bytes(&b).ok()).is_some_and(|b| path_key(&gitdir.join(b)) == path_key(&dir.join(".git")))
    };
    if !own {
        return Err("the folder's git directory belongs to another worktree of this repository; it is not inspected".into());
    }
    Ok((d.to_string(), gitdir))
}

/// `git status` of a worktree: read-only (no optional locks, so the index is never refreshed), with every configured clean/smudge/process
/// filter and fsmonitor switched off, so no program the repository configures runs. Submodule contents are not opened (git would run
/// status inside each one under its own, unchecked configuration); a worktree that has submodules gets a note, which makes it Unknown.
fn local_changes(dir: &str, gitdir: &std::path::Path) -> Result<Local, String> {
    let mut l = Local { changes: LocalChanges::default(), blockers: Vec::new(), in_progress: Vec::new(), notes: Vec::new() };
    // as in `fill`: GIT_NO_LAZY_FETCH needs git 2.44, so a partial clone is not inspected at all
    if has_promisor(dir)? {
        return Err("this is a partial clone (it has a promisor remote), so git status could trigger a fetch".into());
    }
    // "<tag> <mode> <oid> <stage>\t<path>": a lowercase tag is assume-unchanged, `S` skip-worktree; git status does not look at those
    // files, so edits to them would go unseen. Mode 160000 is a submodule, whose contents status is not allowed to open (see above).
    let (mut hidden, mut gitlinks) = (0usize, false);
    for rec in nul_fields(&git_ok(dir, &["ls-files", "-v", "-s", "-z"])?) {
        let tag = rec.first().copied().unwrap_or(b'?');
        hidden += usize::from(tag.is_ascii_lowercase() || tag == b'S');
        gitlinks |= rec.get(2..8) == Some(b"160000".as_slice());
    }
    if gitlinks {
        l.blockers.push("the worktree has submodules; uncommitted work inside them is not inspected".into());
    }
    if hidden > 0 {
        l.blockers.push(format!("{hidden} file(s) are marked assume-unchanged or skip-worktree, so git status cannot see edits to them"));
    }
    // state that lives only in this worktree's git directory and is deleted with it
    for (f, what) in [("rebase-merge", "a rebase"), ("rebase-apply", "a rebase or git am"), ("BISECT_LOG", "a bisect"), ("sequencer", "a cherry-pick or revert sequence")] {
        if gitdir.join(f).exists() {
            l.blockers.push(format!("{what} is in progress in this worktree"));
        }
    }
    for (f, what) in [("MERGE_HEAD", "a merge"), ("CHERRY_PICK_HEAD", "a cherry-pick"), ("REVERT_HEAD", "a revert")] {
        if gitdir.join(f).exists() {
            l.in_progress.push(format!("{what} is in progress in this worktree"));
        }
    }
    let refs = git_ok(dir, &["for-each-ref", "--count=1", "--format=%(refname)", "refs/worktree/", "refs/bisect/", "refs/rewritten/"])?;
    if !refs.iter().all(u8::is_ascii_whitespace) {
        l.blockers.push("the worktree has refs of its own (refs/worktree, refs/bisect or refs/rewritten) that would be deleted with it".into());
    }
    let cfg = git::filter_config(dir)?;
    let mut c = git::command(dir, true);
    git::apply_config(&mut c, &cfg);
    c.env("GIT_NO_REPLACE_OBJECTS", "1").env("GIT_NO_LAZY_FETCH", "1").args([
        "status",
        "--porcelain=v2",
        "-z",
        "--no-renames",
        "--untracked-files=all",
        "--ignored=matching",
        "--ignore-submodules=dirty",
    ]);
    let o = git::exec_raw_limited(c, GIT_TIMEOUT, OUTPUT_LIMIT.with(|l| l.get())).map_err(|e| format!("git status failed: {e}"))?;
    if !o.ok {
        return Err(format!("git status failed: {}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    // git status exits 0 when it could not open a directory or read an ignore file, and simply leaves those files out: a warning means the
    // listing may be incomplete, so it must never end in a "clean" or "superseded" verdict
    let stderr = String::from_utf8_lossy(&o.stderr);
    if let Some(l) = stderr.lines().find(|l| ["warning:", "error:", "fatal:"].iter().any(|p| l.trim_start().starts_with(p))) {
        return Err(format!("git status reported a problem, so its file list may be incomplete: {}", l.trim()));
    }
    let (mut tracked, mut untracked) = (Vec::new(), Vec::new());
    let mut conflicted = 0usize;
    let mut ignored_count = 0usize;
    let fields = nul_fields(&o.stdout);
    let mut i = 0;
    while i < fields.len() {
        let rec = fields[i];
        i += 1;
        // "1 XY sub mH mI mW hH hI path", "2 XY sub mH mI mW hH hI Xscore path\0orig", "u XY sub m1 m2 m3 mW h1 h2 h3 path", "? path", "! path"
        let (n, kind) = match rec.first() {
            Some(b'1') => (9, 1),
            Some(b'2') => (10, 2),
            Some(b'u') => (11, 3),
            Some(b'?') => (2, 4),
            Some(b'!') => (2, 5),
            Some(b'#') => continue,
            _ => return Err("unexpected output from git status".into()),
        };
        let parts: Vec<&[u8]> = rec.splitn(n, |b| *b == b' ').collect();
        if parts.len() != n {
            return Err("unexpected output from git status".into());
        }
        let p = parts[n - 1];
        match kind {
            4 => untracked.push(p.to_vec()),
            5 => ignored_count += 1,
            _ => {
                let xy: String = String::from_utf8_lossy(parts[1]).chars().map(|c| if c == '.' { ' ' } else { c }).collect();
                if xy.chars().count() != 2 {
                    return Err("unexpected output from git status".into());
                }
                if kind == 2 {
                    i += 1; // the original path of a rename or copy
                }
                if kind == 3 {
                    conflicted += 1;
                }
                tracked.push((p.to_vec(), xy));
            }
        }
    }
    tracked.sort();
    untracked.sort();
    let mut ch = l.changes;
    let total = tracked.len() + untracked.len();
    let (tracked_total, untracked_total) = (tracked.len(), untracked.len());
    for (p, s) in tracked {
        if ch.tracked.len() + ch.untracked.len() >= MAX_FILES {
            break;
        }
        ch.tracked.push(ChangedFile { path: String::from_utf8_lossy(&p).into_owned(), status: s });
    }
    for p in untracked {
        if ch.tracked.len() + ch.untracked.len() >= MAX_FILES {
            break;
        }
        ch.untracked.push(String::from_utf8_lossy(&p).into_owned());
    }
    ch.truncated = total > MAX_FILES;
    (ch.tracked_total, ch.untracked_total) = (tracked_total, untracked_total);
    ch.conflicted = conflicted;
    ch.ignored_count = ignored_count;
    if ch.truncated {
        l.notes.push(format!("{tracked_total} tracked change(s) and {untracked_total} untracked file(s); only the first {MAX_FILES} are listed"));
    }
    l.changes = ch;
    Ok(l)
}

/// What `local_changes` found: the changes, causes that make the verdict Unknown, an operation in progress (uncommitted work), notes.
struct Local {
    changes: LocalChanges,
    blockers: Vec<String>,
    in_progress: Vec<String>,
    notes: Vec<String>,
}

fn decide_worktree(ev: &mut WorktreeEvidence, failed: bool, in_progress: bool) {
    let mut unknown = failed;
    if ev.is_main {
        ev.reasons.push("main checkout".into());
        unknown = true;
    }
    if let Some(l) = &ev.locked {
        ev.reasons.push(format!("the worktree is locked ({l}); someone marked it to be kept"));
        unknown = true;
    }
    if ev.prunable.is_some() || ev.missing || ev.changes.is_none() {
        unknown = true;
    }
    let bv = ev.branch_evidence.as_ref().map(|b| b.verdict);
    let what = if ev.detached { "the detached HEAD commit" } else { "the branch" };
    if bv.is_none() || bv == Some(Verdict::Unknown) {
        ev.reasons.push(format!("could not tell whether {what} is on the default branch"));
        unknown = true;
    }
    if let Some(c) = &ev.changes {
        if c.ignored_count > 0 {
            ev.reasons.push(format!("{} ignored file(s) or folder(s) would be deleted with the worktree (counted, not listed)", c.ignored_count));
        }
    }
    if unknown {
        ev.verdict = WorktreeVerdict::Unknown;
        return;
    }
    let c = ev.changes.as_ref().expect("checked above");
    let dirty = !c.tracked.is_empty() || !c.untracked.is_empty() || c.conflicted > 0 || in_progress;
    if dirty {
        ev.reasons.push(format!("uncommitted work: changed or untracked files, {} conflict(s), or an operation in progress", c.conflicted));
    }
    ev.verdict = match (bv, dirty) {
        (Some(Verdict::AllOnDefault), false) => WorktreeVerdict::Superseded,
        (Some(Verdict::AllOnDefault), true) => {
            ev.reasons.push(format!("every commit of {what} is on the default branch, but the uncommitted edits are not compared with it and would be lost"));
            WorktreeVerdict::SupersededButDirty
        }
        (Some(Verdict::PartlyOnDefault), false) => WorktreeVerdict::PartlyOnDefault,
        _ => WorktreeVerdict::UniqueWork,
    };
}

#[cfg(test)]
mod limit_tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn a_failed_promisor_probe_is_an_error_not_no_promisor() {
        let out = |ok, code, stdout: &[u8], stderr: &str| Out { ok, code, stdout: stdout.to_vec(), stderr: stderr.into() };
        assert_eq!(promisor_answer(&out(true, Some(0), b"remote.origin.promisor true\n", "")), Ok(true));
        assert_eq!(promisor_answer(&out(false, Some(1), b"", "")), Ok(false), "exit 1 with no output is \"no match\"");
        assert!(promisor_answer(&out(false, Some(3), b"", "fatal: bad config line 1")).is_err(), "an unparsable config must fail closed");
        assert!(promisor_answer(&out(false, Some(1), b"", "error: something")).is_err());
        assert!(promisor_answer(&out(false, None, b"", "")).is_err(), "killed by a signal");
    }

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
        // no background maintenance or gc: git can prune a worktree record a test is still building
        for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0")] {
            g(&["config", k, v]);
        }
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
        // no background maintenance or gc: git can prune a worktree record a test is still building
        for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0")] {
            g(&repo, &["config", k, v]);
        }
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
    fn worktree_evidence_uses_the_pr_lookup_for_its_branch_only() {
        let repo = fixture("worktree");
        let r = repo.to_str().unwrap();
        let wt = repo.with_file_name(format!("{}-wt", repo.file_name().unwrap().to_string_lossy()));
        let _ = std::fs::remove_dir_all(&wt);
        g(&repo, &["worktree", "add", "-q", wt.to_str().unwrap(), "feat"]);
        let w = wt.to_str().unwrap();
        let tip = g(&repo, &["rev-parse", "refs/heads/feat"]);
        assert_eq!(worktree_evidence(r, w).unwrap().verdict, WorktreeVerdict::UniqueWork, "git alone cannot prove it");
        let ev = worktree_evidence_with_lookup(r, w, &|_, b| {
            assert_eq!(b, "feat");
            Ok(vec![pr(4, &tip, "main")])
        })
        .unwrap();
        assert_eq!(ev.verdict, WorktreeVerdict::Superseded, "{:?}", ev.reasons);
        assert_eq!(ev.branch_evidence.unwrap().merged_pr, Some(PrEvidence { number: 4, base: "main".into() }));

        // a detached HEAD has no branch to ask about
        g(&wt, &["checkout", "-q", "--detach"]);
        let never = |_: &str, _: &str| -> Result<Vec<MergedPr>, String> { panic!("must not ask GitHub") };
        assert_eq!(worktree_evidence_with_lookup(r, w, &never).unwrap().verdict, WorktreeVerdict::UniqueWork);
        let _ = std::fs::remove_dir_all(&wt);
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
