//! Read-only git inspection. Everything shells out to the `git` CLI so results
//! match exactly what you would see in a terminal. Nothing here mutates a repo
//! (mutations live in `actions.rs`).

use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SEP: char = '\u{1f}';
const DAY: i64 = 86_400;
const WORKTREE_STALE_DAYS: i64 = 14;
const BRANCH_STALE_DAYS: i64 = 45;
const MAX_CHERRY_CHECKS: usize = 80;
const MAX_REMOTE_BRANCHES: usize = 300;

// ---------------------------------------------------------------- types ----

#[derive(Serialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Dirty {
    pub staged: u32,
    pub modified: u32,
    pub untracked: u32,
    pub conflicted: u32,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Owner {
    /// "agent" | "assisted" | "human" | "unknown"
    pub kind: String,
    pub hint: String,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    pub path: String,
    pub name: String,
    pub branch: Option<String>,
    pub head: String,
    pub detached: bool,
    pub is_main: bool,
    pub locked: Option<String>,
    pub prunable: Option<String>,
    pub missing: bool,
    pub dirty: Dirty,
    pub has_upstream: bool,
    pub upstream_gone: bool,
    pub ahead: u32,
    pub behind: u32,
    pub unique_vs_default: u32,
    pub patch_equivalent: bool,
    pub last_commit_ts: i64,
    pub last_author: String,
    pub last_subject: String,
    pub stale: bool,
    /// Ignored (untracked-by-rule) files that `git worktree remove` would delete, excluding regenerable build output.
    pub ignored_files: Vec<String>,
    /// SAFE | NEEDS COMMIT | NEEDS PUSH | NEEDS MERGE | ABANDONED | CONFLICTED
    pub status: String,
    pub reasons: Vec<String>,
    pub owner: Owner,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Branch {
    pub name: String,
    pub sha: String,
    pub upstream: Option<String>,
    pub upstream_gone: bool,
    pub ahead_main: u32,
    pub behind_main: u32,
    pub ahead_upstream: u32,
    pub behind_upstream: u32,
    pub last_commit_ts: i64,
    pub author: String,
    pub subject: String,
    pub is_default: bool,
    pub is_current: bool,
    pub worktree: Option<String>,
    pub merged: bool,
    pub patch_equivalent: bool,
    pub stale: bool,
    /// default | merged | ahead | diverged | gone | abandoned
    pub status: String,
    /// Keep | Delete | Push | Open PR | Rebase | Review | Archive
    pub action: String,
    pub rationale: String,
    pub proof: Vec<String>,
    pub deletable: bool,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RemoteBranch {
    pub name: String,
    pub last_commit_ts: i64,
    pub author: String,
    pub ahead_main: u32,
    pub behind_main: u32,
    pub merged: bool,
    pub has_local: bool,
    pub note: String,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Stash {
    pub name: String,
    pub message: String,
    pub ts: i64,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct GraphCommit {
    pub sha: String,
    pub subject: String,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct GraphBranch {
    pub name: String,
    pub fork_index: usize,
    pub older: bool,
    pub commits: Vec<GraphCommit>,
    pub ahead: u32,
    pub has_worktree: bool,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Graph {
    pub main: Vec<GraphCommit>,
    pub branches: Vec<GraphBranch>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct HealthItem {
    pub label: String,
    pub count: u32,
    pub penalty: u32,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub score: u32,
    pub items: Vec<HealthItem>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub path: String,
    pub name: String,
    pub default_branch: String,
    pub base: String,
    pub remote_url: Option<String>,
    pub current_branch: Option<String>,
    pub last_fetch_ts: Option<i64>,
    pub now: i64,
    pub worktrees: Vec<Worktree>,
    pub branches: Vec<Branch>,
    pub remote_branches: Vec<RemoteBranch>,
    pub stashes: Vec<Stash>,
    pub graph: Graph,
    pub health: Health,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RepoRef {
    pub path: String,
    pub name: String,
    pub via_worktree: bool,
}

// -------------------------------------------------------------- helpers ----

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Every git invocation goes through here. Repositories can be untrusted, so
/// neutralise config that would make git execute repository-controlled code
/// (fsmonitor, hooks, external protocols) and never prompt for credentials.
pub(crate) fn command(dir: &str, read_only: bool) -> Command {
    let hooks = format!("core.hooksPath={}", if cfg!(windows) { "NUL" } else { "/dev/null" });
    let mut c = Command::new("git");
    c.arg("-C")
        .arg(dir)
        .args(["-c", "core.fsmonitor=false", "-c", &hooks, "-c", "core.pager=cat", "-c", "protocol.ext.allow=never"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PROTOCOL_FROM_USER", "0")
        .env("LC_ALL", "C")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE");
    if read_only {
        c.env("GIT_OPTIONAL_LOCKS", "0");
    }
    c
}

pub(crate) struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

pub(crate) struct RawOutput {
    pub ok: bool,
    /// the exit code, or None when the process was ended by a signal
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Stop a child process from opening a console window. The release desktop app has no console of its
/// own, so on Windows every spawned `git.exe` would otherwise flash up a window of its own.
pub fn hide_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Run a command with a hard timeout so a hung git/network call can't freeze the app.
pub(crate) fn exec_raw(cmd: Command, timeout: Duration) -> Result<RawOutput, String> {
    exec_raw_limited(cmd, timeout, usize::MAX)
}

/// `exec_raw`, but standard output is never buffered past `max_stdout` bytes: once the command writes more, it is killed and the call
/// fails, so an untrusted repository cannot make one call hold an unbounded amount of memory.
pub(crate) fn exec_raw_limited(mut cmd: Command, timeout: Duration, max_stdout: usize) -> Result<RawOutput, String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    hide_window(&mut cmd);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("failed to run {}: {e}", cmd.get_program().to_string_lossy()))?;
    let so = child.stdout.take().ok_or("no stdout")?;
    let mut se = child.stderr.take().ok_or("no stderr")?;
    let over = Arc::new(AtomicBool::new(false));
    let over_r = Arc::clone(&over);
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        // read one byte past the limit to tell "exactly at the limit" from "over it"; dropping the pipe afterwards stops the writer
        let _ = so.take((max_stdout as u64).saturating_add(1)).read_to_end(&mut b);
        if b.len() > max_stdout {
            over_r.store(true, Ordering::SeqCst);
        }
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = se.read_to_end(&mut b);
        b
    });
    let start = Instant::now();
    let too_much = || format!("output was larger than {max_stdout} bytes");
    let status = loop {
        if over.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = t_out.join();
            let _ = t_err.join();
            return Err(too_much());
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = t_out.join();
                    let _ = t_err.join();
                    return Err(format!("timed out after {}s", timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let stdout = t_out.join().unwrap_or_default();
    let stderr = t_err.join().unwrap_or_default();
    // the process may have exited before the reader noticed it was over the limit
    if stdout.len() > max_stdout {
        return Err(too_much());
    }
    Ok(RawOutput { ok: status.success(), code: status.code(), stdout, stderr })
}

/// Like `exec_raw`, with output decoded lossily as text.
pub(crate) fn exec(cmd: Command, timeout: Duration) -> Result<Output, String> {
    let o = exec_raw(cmd, timeout)?;
    Ok(Output {
        ok: o.ok,
        stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
    })
}

/// `-c` overrides that switch off every configured clean/smudge/process filter for one git call. Git runs clean filters when it compares
/// worktree files (status, diff, worktree remove), which executes a program from the repository's own config, so any call that looks at a
/// worktree of a repository we did not write goes through this. An empty command means "no filter"; `required=false` stops git from dying
/// about it. Fails if the configuration cannot be read, because then nothing is known to be switched off.
pub(crate) fn config_names(dir: &str) -> Result<Vec<String>, String> {
    // `-z` ends each name with a NUL, so a name containing a newline or any other character still arrives whole
    let mut c = command(dir, true);
    c.args(["config", "--list", "--name-only", "-z"]);
    let o = exec_raw(c, Duration::from_secs(60)).map_err(|e| format!("could not read the git configuration ({e})"))?;
    if !o.ok {
        return Err(format!("could not read the git configuration ({})", String::from_utf8_lossy(&o.stderr).trim()));
    }
    Ok(o.stdout.split(|b| *b == 0).filter(|n| !n.is_empty()).map(|n| String::from_utf8_lossy(n).into_owned()).collect())
}

/// Names of the configured filters (`filter.<name>.clean|smudge|process|required`).
pub(crate) fn filter_names(dir: &str) -> Result<std::collections::BTreeSet<String>, String> {
    let mut names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for k in config_names(dir)? {
        if let Some(rest) = k.strip_prefix("filter.") {
            if let Some(name) = [".clean", ".smudge", ".process", ".required"].iter().find_map(|suf| rest.strip_suffix(suf)) {
                names.insert(name.to_string());
            }
        }
    }
    Ok(names)
}

/// Config entries that switch off every configured clean/smudge/process filter for one git call. Git runs clean filters when it compares
/// worktree files (status, diff, worktree remove), which executes a program from the repository's own config, so any call that looks at a
/// worktree of a repository we did not write goes through this. An empty command means "no filter"; `required=false` stops git from dying
/// about it. They are handed over through `GIT_CONFIG_COUNT`/`KEY`/`VALUE` (see `apply_config`), never through `-c key=value`, which git
/// splits at the first `=`: a filter named `a=b` would then escape. Fails if the configuration cannot be read.
pub(crate) fn filter_config(dir: &str) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    for name in filter_names(dir)? {
        for var in ["clean", "smudge", "process"] {
            out.push((format!("filter.{name}.{var}"), String::new()));
        }
        out.push((format!("filter.{name}.required"), "false".to_string()));
    }
    Ok(out)
}

/// Hand config entries to one git invocation through the environment, where a key and its value are separate strings.
pub(crate) fn apply_config(cmd: &mut Command, cfg: &[(String, String)]) {
    if cfg.is_empty() {
        return;
    }
    cmd.env("GIT_CONFIG_COUNT", cfg.len().to_string());
    for (i, (k, v)) in cfg.iter().enumerate() {
        cmd.env(format!("GIT_CONFIG_KEY_{i}"), k).env(format!("GIT_CONFIG_VALUE_{i}"), v);
    }
}

/// `run` with every filter switched off, for commands that look at worktree files.
fn run_nofilter(dir: &str, args: &[&str]) -> Result<String, String> {
    let cfg = filter_config(dir)?;
    let mut c = command(dir, true);
    apply_config(&mut c, &cfg);
    c.args(args);
    let o = exec(c, Duration::from_secs(60))?;
    if o.ok { Ok(o.stdout) } else { Err(o.stderr.trim().to_string()) }
}

pub(crate) fn run(dir: &str, args: &[&str]) -> Result<String, String> {
    let mut c = command(dir, true);
    c.args(args);
    let o = exec(c, Duration::from_secs(60))?;
    if o.ok { Ok(o.stdout) } else { Err(o.stderr.trim().to_string()) }
}

/// Mutating git call (used only by actions.rs). Returns combined output.
pub(crate) fn run_mut(dir: &str, args: &[&str], timeout: Duration) -> Result<String, String> {
    run_mut_cfg(dir, args, timeout, &[])
}

/// `run_mut` with extra config entries for this one call (see `apply_config`).
pub(crate) fn run_mut_cfg(dir: &str, args: &[&str], timeout: Duration, cfg: &[(String, String)]) -> Result<String, String> {
    let mut c = command(dir, false);
    apply_config(&mut c, cfg);
    c.args(args);
    let o = exec(c, timeout)?;
    let text = format!("{}{}", o.stdout, o.stderr).trim().to_string();
    if o.ok { Ok(text) } else { Err(text) }
}

/// Run a read-only git command and return its stdout byte for byte (no trimming, no text decoding), e.g. a binary-safe patch.
#[cfg(feature = "archive-cleanup")]
pub(crate) fn run_bytes(dir: &str, args: &[&str], timeout: Duration) -> Result<Vec<u8>, String> {
    run_bytes_cfg(dir, args, timeout, &[])
}

/// `run_bytes` with extra config entries for this one call (see `apply_config`).
#[cfg(feature = "archive-cleanup")]
pub(crate) fn run_bytes_cfg(dir: &str, args: &[&str], timeout: Duration, cfg: &[(String, String)]) -> Result<Vec<u8>, String> {
    let mut c = command(dir, true);
    apply_config(&mut c, cfg);
    c.args(args);
    let o = exec_raw(c, timeout)?;
    if o.ok { Ok(o.stdout) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
}

/// Canonical, forward-slash path string (strips Windows' verbatim prefix) so paths compare equal to git's output.
pub fn norm_path(p: &Path) -> String {
    let c = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    plain_slashes(&c.to_string_lossy())
}

/// `s` with forward slashes and without the verbatim prefix Windows' canonicalize adds: `\\?\C:\x` becomes `C:/x`, and
/// `\\?\UNC\server\share\x` becomes `//server/share/x` (the form git prints for a network path), not `UNC/server/share/x`.
fn plain_slashes(s: &str) -> String {
    let s = s.replace('\\', "/");
    match s.strip_prefix("//?/") {
        Some(rest) if rest.get(..4).is_some_and(|h| h.eq_ignore_ascii_case("UNC/")) => format!("//{}", &rest[4..]),
        Some(rest) => rest.to_string(),
        None => s,
    }
}

/// The path itself (not its target) is a symlink, a junction or another reparse point. Lenient: a path that cannot be looked at counts
/// as not a link (for display and evidence); a guard before a destructive step uses `link_status` and refuses on an error.
pub(crate) fn is_link(p: &Path) -> bool {
    link_status(p).unwrap_or(false)
}

/// Like `is_link`, but an lstat failure is returned instead of read as "not a link".
pub(crate) fn link_status(p: &Path) -> std::io::Result<bool> {
    let m = std::fs::symlink_metadata(p)?;
    #[cfg(windows)]
    let reparse = {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    #[cfg(not(windows))]
    let reparse = false;
    Ok(m.file_type().is_symlink() || reparse)
}

/// Every folder that belongs to the repository at `repo`: the path given, its top level, the common git folder and every worktree.
/// An error when git cannot list them.
pub(crate) fn repo_roots(repo: &str) -> Result<Vec<PathBuf>, String> {
    let mut roots = vec![PathBuf::from(repo)];
    if let Ok(t) = run(repo, &["rev-parse", "--show-toplevel"]) {
        roots.push(PathBuf::from(t.trim()));
    }
    let common = run(repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).map_err(|e| format!("could not read the repository: {e}"))?;
    roots.push(PathBuf::from(common.trim()));
    let wts = worktree_paths(repo).map_err(|e| format!("could not list the worktrees: {e}"))?;
    roots.extend(wts.into_iter().map(PathBuf::from));
    Ok(roots)
}

/// The forms a path can be compared in: as given (made absolute lexically, links not followed) and resolved (every link followed). A file
/// reached through a link in a folder is inside that folder by the first form even when the link leads out of it.
fn path_forms(p: &Path) -> Vec<String> {
    let mut v = vec![plain_slashes(&p.to_string_lossy()), norm_path(p)];
    v.dedup();
    v
}

/// Is `child` the folder `root` or somewhere inside it, by its own path or by where its links lead (and likewise for `root`)? Letter case
/// is folded on Windows and macOS, whose file systems ignore it by default: folding, like checking both forms, can only find more paths
/// inside, never fewer. A root of `/` (or a drive root) contains everything under it.
pub(crate) fn is_inside(child: &Path, root: &Path) -> bool {
    let fold = |s: String| if cfg!(any(windows, target_os = "macos")) { s.to_lowercase() } else { s };
    let roots: Vec<String> = path_forms(root).into_iter().map(|r| fold(r).trim_end_matches('/').to_string()).collect();
    path_forms(child).into_iter().map(fold).any(|c| roots.iter().any(|r| c == *r || c.starts_with(&format!("{r}/"))))
}

/// The folder of the repository at `repo` (see `repo_roots`) that `program` is in, by its own path or by where its links lead; `None` when
/// it is outside all of them. For a front end about to start a program beside a repository: one found inside it could have been planted by
/// it. An error when `repo` is not a repository git can read.
pub fn repo_folder_containing(program: &Path, repo: &str) -> Result<Option<PathBuf>, String> {
    Ok(repo_roots(repo)?.into_iter().find(|r| is_inside(program, r)))
}

/// Drop `user:password@` from a remote URL before it reaches the UI.
fn redact_url(u: &str) -> String {
    if let Some(i) = u.find("://") {
        let (scheme, rest) = u.split_at(i + 3);
        let end = rest.find('/').unwrap_or(rest.len());
        if let Some(at) = rest[..end].rfind('@') {
            return format!("{scheme}{}", &rest[at + 1..]);
        }
    }
    u.to_string()
}

fn run_ok(dir: &str, args: &[&str]) -> bool {
    run(dir, args).is_ok()
}

fn dir_name(p: &str) -> String {
    Path::new(p)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string())
}

fn parse_track(track: &str) -> (u32, u32, bool) {
    let mut ahead = 0;
    let mut behind = 0;
    let gone = track.contains("gone");
    for part in track.split(',') {
        let part = part.trim();
        if let Some(n) = part.strip_prefix("ahead ") {
            ahead = n.trim().parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            behind = n.trim().parse().unwrap_or(0);
        }
    }
    (ahead, behind, gone)
}

struct RefRow {
    full: String,
    short: String,
    sha: String,
    upstream: String,
    track: String,
    ts: i64,
    author: String,
    subject: String,
    ahead: u32,
    behind: u32,
}

fn list_refs(path: &str, patterns: &[&str], base: &str) -> Result<Vec<RefRow>, String> {
    let fmt = format!(
        "--format=%(refname){s}%(refname:lstrip=2){s}%(objectname){s}%(upstream:short){s}%(upstream:track,nobracket){s}%(committerdate:unix){s}%(authorname){s}%(subject){s}%(ahead-behind:{base})",
        s = SEP,
        base = base
    );
    let mut args: Vec<&str> = vec!["for-each-ref", &fmt, "--sort=-committerdate"];
    args.extend_from_slice(patterns);
    let out = run(path, &args).map_err(|e| format!("could not list refs (git 2.41 or newer is required): {e}"))?;
    let mut rows = Vec::new();
    for line in out.lines() {
        let f: Vec<&str> = line.split(SEP).collect();
        if f.len() < 9 {
            return Err("unexpected `git for-each-ref` output (git 2.41 or newer is required)".into());
        }
        // A ref named like an option can never be passed safely to other commands.
        if f[1].starts_with('-') {
            continue;
        }
        let mut ab = f[8].split_whitespace();
        let (Some(a), Some(b)) = (ab.next().and_then(|v| v.parse().ok()), ab.next().and_then(|v| v.parse().ok())) else {
            return Err("could not read ahead/behind counts (git 2.41 or newer is required)".into());
        };
        rows.push(RefRow {
            full: f[0].to_string(),
            short: f[1].to_string(),
            sha: f[2].to_string(),
            upstream: f[3].to_string(),
            track: f[4].to_string(),
            ts: f[5].parse().unwrap_or(0),
            author: f[6].to_string(),
            subject: f[7].to_string(),
            ahead: a,
            behind: b,
        });
    }
    Ok(rows)
}

/// True when every commit unique to `tip` has a patch-equivalent in `base`
/// (catches rebase-merges and cherry-picks; squash merges are not detected).
fn cherry_all_applied(path: &str, base: &str, tip: &str) -> bool {
    // `git cherry` is blind to merge commits (which can carry conflict resolutions),
    // so a range containing any merge is never accepted as "already applied".
    let merges = run(path, &["rev-list", "--merges", "--count", &format!("{base}..{tip}")])
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok());
    if merges != Some(0) {
        return false;
    }
    match run(path, &["cherry", base, tip]) {
        Ok(out) => {
            let lines: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
            !lines.is_empty() && lines.iter().all(|l| l.starts_with('-'))
        }
        Err(_) => false,
    }
}

/// Just the name of the default branch, for a re-check that must be cheap and repeatable.
pub(crate) fn default_branch_name(path: &str) -> Result<String, String> {
    detect_default(path).map(|(d, _)| d)
}

fn detect_default(path: &str) -> Result<(String, String), String> {
    let from_remote = run(path, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .ok()
        .map(|s| { let t = s.trim(); t.strip_prefix("origin/").unwrap_or(t).to_string() })
        .filter(|s| !s.is_empty());
    let default = from_remote
        .or_else(|| {
            ["main", "master", "trunk", "develop"].iter().find_map(|b| {
                let r = format!("refs/heads/{b}");
                run_ok(path, &["rev-parse", "--verify", "-q", &r]).then(|| b.to_string())
            })
        })
        .ok_or_else(|| "could not determine the default branch".to_string())?;
    let remote_ref = format!("refs/remotes/origin/{default}");
    let base = if run_ok(path, &["rev-parse", "--verify", "-q", &remote_ref]) {
        format!("origin/{default}")
    } else {
        default.clone()
    };
    Ok((default, base))
}

// ------------------------------------------------------------ worktrees ----

struct RawWt {
    path: String,
    head: String,
    branch: Option<String>,
    detached: bool,
    bare: bool,
    locked: Option<String>,
    prunable: Option<String>,
}

/// Paths of the non-bare worktrees of a repository (the main checkout first), as git reports them.
pub(crate) fn worktree_paths(repo: &str) -> Result<Vec<String>, String> {
    let out = run(repo, &["worktree", "list", "--porcelain"])?;
    Ok(parse_worktrees(&out).into_iter().filter(|w| !w.bare).map(|w| w.path).collect())
}

/// What git says a worktree is right now: the branch it is on, and whether it is detached, locked or prunable.
#[cfg(feature = "archive-cleanup")]
pub(crate) struct Identity {
    pub branch: Option<String>,
    pub detached: bool,
    pub locked: bool,
    pub prunable: bool,
}

/// The current record of the worktree at `path`, or None if git no longer lists one there.
#[cfg(feature = "archive-cleanup")]
pub(crate) fn worktree_identity(repo: &str, path: &str) -> Result<Option<Identity>, String> {
    let out = run(repo, &["worktree", "list", "--porcelain"])?;
    let want = norm_path(Path::new(path));
    Ok(parse_worktrees(&out).into_iter().find(|w| norm_path(Path::new(&w.path)) == want).map(|w| Identity {
        branch: w.branch,
        detached: w.detached,
        locked: w.locked.is_some(),
        prunable: w.prunable.is_some(),
    }))
}

fn parse_worktrees(out: &str) -> Vec<RawWt> {
    let mut v = Vec::new();
    for block in out.split("\n\n") {
        let mut w = RawWt {
            path: String::new(),
            head: String::new(),
            branch: None,
            detached: false,
            bare: false,
            locked: None,
            prunable: None,
        };
        for line in block.lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                w.path = p.to_string();
            } else if let Some(h) = line.strip_prefix("HEAD ") {
                w.head = h.to_string();
            } else if let Some(b) = line.strip_prefix("branch ") {
                w.branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
            } else if line == "detached" {
                w.detached = true;
            } else if line == "bare" {
                w.bare = true;
            } else if line == "locked" {
                w.locked = Some("locked".into());
            } else if let Some(r) = line.strip_prefix("locked ") {
                w.locked = Some(r.to_string());
            } else if line == "prunable" {
                w.prunable = Some("prunable".into());
            } else if let Some(r) = line.strip_prefix("prunable ") {
                w.prunable = Some(r.to_string());
            }
        }
        if !w.path.is_empty() {
            v.push(w);
        }
    }
    v
}

struct StatusInfo {
    dirty: Dirty,
    upstream: bool,
    upstream_gone: bool,
    ahead: u32,
    behind: u32,
}

fn worktree_status(path: &str, no_filter: bool) -> StatusInfo {
    let mut s = StatusInfo { dirty: Dirty::default(), upstream: false, upstream_gone: false, ahead: 0, behind: 0 };
    let args = ["status", "--porcelain=v2", "--branch", "--untracked-files=normal"];
    let out = if no_filter { run_nofilter(path, &args) } else { run(path, &args) }.unwrap_or_default();
    let (mut upstream_set, mut ab_seen) = (false, false);
    for line in out.lines() {
        if let Some(rest) = line.strip_prefix("# branch.upstream ") {
            upstream_set = !rest.trim().is_empty();
        } else if let Some(rest) = line.strip_prefix("# branch.ab ") {
            ab_seen = true;
            for tok in rest.split_whitespace() {
                if let Some(n) = tok.strip_prefix('+') {
                    s.ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = tok.strip_prefix('-') {
                    s.behind = n.parse().unwrap_or(0);
                }
            }
        } else if line.starts_with("1 ") || line.starts_with("2 ") {
            let xy: Vec<char> = line.chars().skip(2).take(2).collect();
            if xy.len() == 2 {
                if xy[0] != '.' {
                    s.dirty.staged += 1;
                }
                if xy[1] != '.' {
                    s.dirty.modified += 1;
                }
            }
        } else if line.starts_with("u ") {
            s.dirty.conflicted += 1;
        } else if line.starts_with("? ") {
            s.dirty.untracked += 1;
        }
    }
    // An upstream is configured but git reports no ahead/behind: the remote branch is gone.
    s.upstream = upstream_set && ab_seen;
    s.upstream_gone = upstream_set && !ab_seen;
    s
}

const REGENERABLE_ANYWHERE: &[&str] = &["node_modules", "__pycache__", ".DS_Store"];
const REGENERABLE_TOP: &[&str] = &[
    "target", "dist", "build", "out", ".next", ".nuxt", ".turbo", ".cache", ".parcel-cache", ".venv", "venv",
    ".pytest_cache", ".mypy_cache", ".ruff_cache", "coverage", ".gradle", "Pods", "DerivedData", ".vite", ".svelte-kit", ".angular",
];

/// Ignored files in a worktree that are NOT obviously regenerable build output. `git worktree remove`
/// deletes ignored files without complaint, so `.env`, local databases and similar must block removal.
pub fn ignored_files(path: &str) -> Vec<String> {
    ignored_files_with(path, false)
}

/// `ignored_files`, optionally with every configured filter switched off (the archived-repository cleanup, which must not run them).
pub(crate) fn ignored_files_with(path: &str, no_filter: bool) -> Vec<String> {
    let args = ["status", "--porcelain=v1", "-z", "--untracked-files=normal", "--ignored=matching"];
    let out = match if no_filter { run_nofilter(path, &args) } else { run(path, &args) } {
        Ok(o) => o,
        Err(_) => return vec!["(could not inspect ignored files)".to_string()],
    };
    let mut v = Vec::new();
    for e in out.split('\0') {
        if let Some(p) = e.strip_prefix("!! ") {
            let p = p.trim_end_matches('/');
            let top = p.split('/').next().unwrap_or(p);
            let regen = p.split('/').any(|c| REGENERABLE_ANYWHERE.contains(&c))
                || REGENERABLE_TOP.contains(&top)
                || p.ends_with(".pyc");
            if !regen {
                v.push(p.to_string());
            }
        }
    }
    v.truncate(12);
    v
}

fn owner_of(path: &str, branch: Option<&str>, is_main: bool, author: &str, trailers: &str) -> Owner {
    let p = path.to_lowercase();
    let b = branch.unwrap_or("").to_lowercase();
    let t = trailers.to_lowercase();
    let agent = |hint: &str| Owner { kind: "agent".into(), hint: hint.into() };
    if p.contains("/.claude/") {
        return agent("Claude Code worktree (path)");
    }
    if p.contains("copilot-worktrees") || b.starts_with("copilot/") {
        return agent("GitHub Copilot");
    }
    if p.contains("/.codex/") || b.starts_with("codex/") {
        return agent("Codex");
    }
    if b.starts_with("claude/") || b.starts_with("worktree-") {
        return agent("Claude Code (branch name)");
    }
    if t.contains("claude") || t.contains("anthropic") {
        return Owner { kind: "assisted".into(), hint: "Claude co-author on recent commits".into() };
    }
    if t.contains("copilot") {
        return Owner { kind: "assisted".into(), hint: "Copilot co-author on recent commits".into() };
    }
    if is_main {
        return Owner { kind: "human".into(), hint: "main checkout".into() };
    }
    if author.is_empty() {
        Owner { kind: "unknown".into(), hint: "no commits".into() }
    } else {
        Owner { kind: "human".into(), hint: format!("last commit by {author}") }
    }
}

// ------------------------------------------------------------- snapshot ----

pub fn snapshot(path: &str) -> Result<Snapshot, String> {
    snapshot_with(path, false)
}

/// A snapshot whose status scans run with every configured filter switched off, for the archived-repository cleanup. Ordinary snapshots
/// keep git's normal filter behaviour, so a Git LFS file is not reported as modified there.
#[cfg(feature = "archive-cleanup")]
pub(crate) fn snapshot_unfiltered(path: &str) -> Result<Snapshot, String> {
    snapshot_with(path, true)
}

fn snapshot_with(path: &str, no_filter: bool) -> Result<Snapshot, String> {
    let now = now();
    let (default_branch, base) = detect_default(path)?;

    let common = run(path, &["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .unwrap_or_default()
        .trim()
        .to_string();
    let last_fetch_ts = std::fs::metadata(Path::new(&common).join("FETCH_HEAD"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);
    let remote_url = run(path, &["remote", "get-url", "origin"]).ok().map(|s| redact_url(s.trim()));

    // --- refs
    let local = list_refs(path, &["refs/heads"], &base)?;
    let remote: Vec<RefRow> = list_refs(path, &["refs/remotes/origin"], &base)?
        .into_iter()
        .filter(|r| r.full != "refs/remotes/origin/HEAD")
        .collect();

    // --- worktrees (raw)
    let all_wts = parse_worktrees(&run(path, &["worktree", "list", "--porcelain"])?);
    // In a bare repo the first entry is the bare repository itself: there is no main checkout.
    let has_main_checkout = all_wts.first().map(|w| !w.bare).unwrap_or(false);
    let raw_wts: Vec<RawWt> = all_wts.into_iter().filter(|w| !w.bare).collect();
    let mut wt_by_branch: HashMap<String, String> = HashMap::new();
    for w in &raw_wts {
        if let Some(b) = &w.branch {
            wt_by_branch.insert(b.clone(), w.path.clone());
        }
    }
    let current_branch = if has_main_checkout { raw_wts.first().and_then(|w| w.branch.clone()) } else { None };
    let local_by_name: HashMap<&str, &RefRow> = local.iter().map(|r| (r.short.as_str(), r)).collect();

    // --- worktrees (enriched)
    let mut worktrees: Vec<Worktree> = Vec::new();
    for (i, w) in raw_wts.iter().enumerate() {
        let is_main = i == 0 && has_main_checkout;
        let missing = !Path::new(&w.path).exists();
        let st = if missing {
            StatusInfo { dirty: Dirty::default(), upstream: false, upstream_gone: false, ahead: 0, behind: 0 }
        } else {
            worktree_status(&w.path, no_filter)
        };
        let head = if w.head.is_empty() { "HEAD".to_string() } else { w.head.clone() };

        let info = run(path, &["log", "-1", &format!("--format=%ct{s}%an{s}%s", s = SEP), &head]).unwrap_or_default();
        let f: Vec<&str> = info.trim_end().split(SEP).collect();
        let last_ts: i64 = f.first().and_then(|v| v.parse().ok()).unwrap_or(0);
        let last_author = f.get(1).unwrap_or(&"").to_string();
        let last_subject = f.get(2).unwrap_or(&"").to_string();
        let trailers = run(
            path,
            &["log", "-n", "8", "--format=%(trailers:key=Co-Authored-By,valueonly,separator=;)", &head],
        )
        .unwrap_or_default();

        let unique: u32 = run(path, &["rev-list", "--count", &format!("{base}..{head}")])
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let patch_eq = unique > 0 && cherry_all_applied(path, &base, &head);
        let stale = last_ts > 0 && now - last_ts > WORKTREE_STALE_DAYS * DAY;

        let mut wt = Worktree {
            path: w.path.clone(),
            name: dir_name(&w.path),
            branch: w.branch.clone(),
            head: head.chars().take(8).collect(),
            detached: w.detached,
            is_main,
            locked: w.locked.clone(),
            prunable: w.prunable.clone(),
            missing,
            dirty: st.dirty,
            has_upstream: st.upstream,
            upstream_gone: st.upstream_gone,
            ahead: st.ahead,
            behind: st.behind,
            unique_vs_default: unique,
            patch_equivalent: patch_eq,
            last_commit_ts: last_ts,
            last_author: last_author.clone(),
            last_subject,
            stale,
            ignored_files: Vec::new(),
            status: String::new(),
            reasons: Vec::new(),
            owner: owner_of(&w.path, w.branch.as_deref(), is_main, &last_author, &trailers),
        };
        classify_worktree(&mut wt, &base);
        if !wt.is_main && !wt.missing && (wt.status == "SAFE" || wt.status == "ABANDONED") {
            wt.ignored_files = ignored_files_with(&wt.path, no_filter);
        }
        worktrees.push(wt);
    }

    // --- local branches
    let mut cherry_budget = MAX_CHERRY_CHECKS;
    let mut branches: Vec<Branch> = Vec::new();
    for r in &local {
        let (ahead_up, behind_up, gone) = parse_track(&r.track);
        let is_default = r.short == default_branch;
        let merged = r.ahead == 0 && !is_default;
        let patch_eq = if r.ahead > 0 && !is_default && cherry_budget > 0 {
            cherry_budget -= 1;
            cherry_all_applied(path, &base, &format!("refs/heads/{}", r.short))
        } else {
            false
        };
        let stale = r.ts > 0 && now - r.ts > BRANCH_STALE_DAYS * DAY;
        let wt = wt_by_branch.get(&r.short).cloned();
        let upstream = if r.upstream.is_empty() { None } else { Some(r.upstream.clone()) };
        let backed_up = upstream.is_some() && !gone && ahead_up == 0;

        let mut proof = Vec::new();
        if merged {
            proof.push(format!("every commit is an ancestor of {base}"));
        }
        if patch_eq {
            proof.push(format!("all commits are patch-equivalent to commits in {base}"));
        }
        if backed_up {
            proof.push(format!("pushed: in sync with {}", upstream.clone().unwrap_or_default()));
        }

        let (status, action, rationale) = if is_default {
            ("default", "Keep", "default branch".to_string())
        } else if wt.is_some() {
            let st = if merged || patch_eq { "merged" } else if gone { "gone" } else if r.behind > 0 && r.ahead > 0 { "diverged" } else { "ahead" };
            (st, "Keep", format!("checked out in a worktree ({})", dir_name(wt.as_deref().unwrap_or(""))))
        } else if merged {
            ("merged", "Delete", format!("fully merged into {base}"))
        } else if patch_eq {
            ("merged", "Delete", format!("content already in {base} (rebased or cherry-picked)"))
        } else if gone {
            ("gone", "Review", "upstream was deleted — probably squash-merged; verify the PR before deleting".to_string())
        } else if stale {
            ("abandoned", "Archive", format!("{} unique commits, no activity for {}+ days", r.ahead, BRANCH_STALE_DAYS))
        } else if r.behind > 0 {
            ("diverged", "Rebase", format!("{} ahead / {} behind {base}", r.ahead, r.behind))
        } else if upstream.is_none() || ahead_up > 0 {
            ("ahead", "Push", format!("{} commit(s) exist only on this machine", if upstream.is_none() { r.ahead } else { ahead_up }))
        } else {
            ("ahead", "Open PR", format!("{} unique commit(s), pushed, not yet merged", r.ahead))
        };

        let deletable = !is_default
            && Some(&r.short) != current_branch.as_ref()
            && wt.is_none()
            && (merged || patch_eq || backed_up);

        branches.push(Branch {
            name: r.short.clone(),
            sha: r.sha.chars().take(8).collect(),
            upstream,
            upstream_gone: gone,
            ahead_main: r.ahead,
            behind_main: r.behind,
            ahead_upstream: ahead_up,
            behind_upstream: behind_up,
            last_commit_ts: r.ts,
            author: r.author.clone(),
            subject: r.subject.clone(),
            is_default,
            is_current: Some(&r.short) == current_branch.as_ref(),
            worktree: wt,
            merged,
            patch_equivalent: patch_eq,
            stale,
            status: status.into(),
            action: action.into(),
            rationale,
            proof,
            deletable,
        });
    }

    // --- remote branches (multi-machine signal)
    let mut remote_branches: Vec<RemoteBranch> = Vec::new();
    for r in remote.iter().take(MAX_REMOTE_BRANCHES) {
        let name = r.short.strip_prefix("origin/").unwrap_or(&r.short).to_string();
        if name == default_branch {
            continue;
        }
        let has_local = local_by_name.contains_key(name.as_str());
        let merged = r.ahead == 0;
        let note = if merged {
            "merged — remote branch can be deleted".to_string()
        } else if !has_local {
            "exists only on the remote (another machine or never checked out here)".to_string()
        } else {
            String::new()
        };
        remote_branches.push(RemoteBranch {
            name,
            last_commit_ts: r.ts,
            author: r.author.clone(),
            ahead_main: r.ahead,
            behind_main: r.behind,
            merged,
            has_local,
            note,
        });
    }

    // --- stashes
    let stashes: Vec<Stash> = run(path, &["stash", "list", &format!("--format=%gd{s}%gs{s}%ct", s = SEP)])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(SEP).collect();
            (f.len() >= 3).then(|| Stash { name: f[0].into(), message: f[1].into(), ts: f[2].parse().unwrap_or(0) })
        })
        .collect();

    let graph = build_graph(path, &base, &branches);
    let health = compute_health(&worktrees, &branches, &stashes, &remote_branches);

    Ok(Snapshot {
        path: path.to_string(),
        name: dir_name(path),
        default_branch,
        base,
        remote_url,
        current_branch,
        last_fetch_ts,
        now,
        worktrees,
        branches,
        remote_branches,
        stashes,
        graph,
        health,
    })
}

fn classify_worktree(w: &mut Worktree, base: &str) {
    let d = &w.dirty;
    let dirty_total = d.staged + d.modified + d.untracked;
    let mut reasons: Vec<String> = Vec::new();

    let status = if d.conflicted > 0 {
        reasons.push(format!("{} conflicted file(s)", d.conflicted));
        "CONFLICTED"
    } else if dirty_total > 0 {
        let mut parts = Vec::new();
        if d.staged > 0 { parts.push(format!("{} staged", d.staged)); }
        if d.modified > 0 { parts.push(format!("{} modified", d.modified)); }
        if d.untracked > 0 { parts.push(format!("{} untracked", d.untracked)); }
        reasons.push(parts.join(", "));
        "NEEDS COMMIT"
    } else if w.detached && w.unique_vs_default > 0 && !w.patch_equivalent {
        reasons.push(format!("detached HEAD with {} commit(s) not in {base} — create a branch to keep them", w.unique_vs_default));
        "NEEDS PUSH"
    } else if !w.detached && w.ahead > 0 {
        reasons.push(format!("{} commit(s) not pushed", w.ahead));
        "NEEDS PUSH"
    } else if !w.detached && w.upstream_gone && w.unique_vs_default > 0 && !w.patch_equivalent {
        reasons.push(format!("upstream branch was deleted and {} commit(s) are not in {base} — verify they were merged (squash?) before discarding", w.unique_vs_default));
        "NEEDS MERGE"
    } else if !w.detached && !w.has_upstream && w.unique_vs_default > 0 && !w.patch_equivalent {
        reasons.push(format!("branch has no upstream and {} commit(s) not in {base}", w.unique_vs_default));
        "NEEDS PUSH"
    } else if w.unique_vs_default > 0 && !w.patch_equivalent {
        reasons.push(format!("{} commit(s) pushed but not merged into {base}", w.unique_vs_default));
        "NEEDS MERGE"
    } else if !w.is_main && (w.missing || w.prunable.is_some()) {
        reasons.push("directory is missing — `git worktree prune` will clear it".into());
        "ABANDONED"
    } else if !w.is_main && w.stale {
        reasons.push(format!("clean, no commits for {}+ days", WORKTREE_STALE_DAYS));
        "ABANDONED"
    } else {
        if !w.is_main && w.unique_vs_default == 0 {
            reasons.push(format!("nothing unique — already in {base}"));
        } else if w.patch_equivalent {
            reasons.push(format!("content already in {base}"));
        } else {
            reasons.push("clean".into());
        }
        "SAFE"
    };

    if w.behind > 0 && w.is_main {
        reasons.push(format!("{} behind upstream", w.behind));
    }
    if let Some(l) = &w.locked {
        reasons.push(format!("locked: {l}"));
    }
    w.status = status.to_string();
    w.reasons = reasons;
}

// ---------------------------------------------------------------- graph ----

fn build_graph(path: &str, base: &str, branches: &[Branch]) -> Graph {
    let log = run(
        path,
        &["log", "--first-parent", "-n", "14", &format!("--format=%H{s}%h{s}%s", s = SEP), base],
    )
    .unwrap_or_default();
    let mut full: Vec<String> = Vec::new();
    let mut main: Vec<GraphCommit> = Vec::new();
    for l in log.lines() {
        let f: Vec<&str> = l.split(SEP).collect();
        if f.len() >= 3 {
            full.push(f[0].to_string());
            main.push(GraphCommit { sha: f[1].to_string(), subject: f[2].to_string() });
        }
    }
    full.reverse();
    main.reverse();

    let mut gb: Vec<GraphBranch> = Vec::new();
    let wanted: Vec<&Branch> = branches
        .iter()
        .filter(|b| !b.is_default && b.ahead_main > 0 && !b.merged && !b.patch_equivalent)
        .take(12)
        .collect();
    for b in wanted {
        let tip = format!("refs/heads/{}", b.name);
        let fork = run(path, &["merge-base", base, &tip]).unwrap_or_default().trim().to_string();
        let (fork_index, older) = match full.iter().position(|s| *s == fork) {
            Some(i) => (i, false),
            None => (0, true),
        };
        let range = format!("{base}..{tip}");
        let log = run(path, &["log", "-n", "3", &format!("--format=%h{s}%s", s = SEP), &range]).unwrap_or_default();
        let mut commits: Vec<GraphCommit> = log
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split(SEP).collect();
                (f.len() >= 2).then(|| GraphCommit { sha: f[0].into(), subject: f[1].into() })
            })
            .collect();
        commits.reverse();
        gb.push(GraphBranch {
            name: b.name.clone(),
            fork_index,
            older,
            commits,
            ahead: b.ahead_main,
            has_worktree: b.worktree.is_some(),
        });
    }
    Graph { main, branches: gb }
}

// --------------------------------------------------------------- health ----

fn compute_health(wts: &[Worktree], branches: &[Branch], stashes: &[Stash], remotes: &[RemoteBranch]) -> Health {
    let count = |s: &str| wts.iter().filter(|w| w.status == s).count() as u32;
    let mut items: Vec<HealthItem> = Vec::new();
    let mut add = |label: &str, count: u32, each: u32, cap: u32| {
        if count > 0 {
            items.push(HealthItem { label: label.into(), count, penalty: (count * each).min(cap) });
        }
    };
    add("Conflicted worktrees", count("CONFLICTED"), 15, 30);
    add("Worktrees with uncommitted work", count("NEEDS COMMIT"), 8, 24);
    add("Worktrees with unpushed commits", count("NEEDS PUSH"), 8, 24);
    add("Worktrees awaiting merge", count("NEEDS MERGE"), 3, 12);
    add("Abandoned worktrees", count("ABANDONED"), 4, 16);
    add(
        "Merged branches still around",
        branches.iter().filter(|b| b.action == "Delete").count() as u32,
        1,
        12,
    );
    add(
        "Branches needing review",
        branches.iter().filter(|b| b.action == "Archive" || b.action == "Review").count() as u32,
        2,
        10,
    );
    add("Stashes", stashes.len() as u32, 1, 5);
    add("Merged remote branches not deleted", remotes.iter().filter(|r| r.merged).count() as u32, 1, 8);
    let penalty: u32 = items.iter().map(|i| i.penalty).sum();
    Health { score: 100u32.saturating_sub(penalty), items }
}

// ------------------------------------------------------------ discovery ----

/// Extra rules for [`discover_with`]. The default is what [`discover`] does.
#[derive(Default, Clone, Copy)]
pub struct DiscoverOptions<'a> {
    /// Folder names which, like `.git`, make a folder a project (for example `.github`).
    pub markers: &'a [&'a str],
    /// Folder names not to search, on top of dot folders, `node_modules`, `target` and `Library`.
    pub skip: &'a [&'a str],
}

/// A project found by [`discover_with`].
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    #[serde(flatten)]
    pub repo: RepoRef,
    /// Has a `.git` folder of its own. A symlinked `.git` does not count.
    pub git: bool,
    /// The requested markers present as real folders.
    pub markers: Vec<String>,
}

/// A real folder, not a symlink to one.
fn real_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).map(|m| m.is_dir()).unwrap_or(false)
}

fn walk(dir: &Path, depth: u32, opts: &DiscoverOptions, repos: &mut Vec<PathBuf>, worktrees: &mut Vec<PathBuf>) {
    let dotgit = dir.join(".git");
    // A symlinked `.git` is neither: following it would register someone else's repository.
    let kind = std::fs::symlink_metadata(&dotgit).map(|m| m.file_type());
    if kind.as_ref().map(|t| t.is_dir()).unwrap_or(false) {
        repos.push(dir.to_path_buf());
        return;
    }
    if kind.as_ref().map(|t| t.is_file()).unwrap_or(false) {
        worktrees.push(dir.to_path_buf());
        return;
    }
    // Git would follow a symlinked `.git` from here, so a marker must not register such a folder either.
    let linked = kind.as_ref().map(|t| t.is_symlink()).unwrap_or(false);
    if !linked && opts.markers.iter().any(|m| real_dir(&dir.join(m))) {
        repos.push(dir.to_path_buf());
        return;
    }
    if depth >= DISCOVER_DEPTH {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || ["node_modules", "target", "Library"].contains(&name.as_str()) || opts.skip.contains(&name.as_str()) {
            continue;
        }
        if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            walk(&e.path(), depth + 1, opts, repos, worktrees);
        }
    }
}

const DISCOVER_DEPTH: u32 = 3;

pub fn discover(root: &str) -> Result<Vec<RepoRef>, String> {
    Ok(discover_with(root, &DiscoverOptions::default())?.into_iter().map(|p| p.repo).collect())
}

/// Find the projects under `root` (depth 3): repositories, the main repositories of linked
/// worktrees, and folders holding one of `opts.markers`. A project is not searched further.
pub fn discover_with(root: &str, opts: &DiscoverOptions) -> Result<Vec<Project>, String> {
    let root_path = Path::new(root);
    if !root_path.is_dir() {
        return Err(format!("{root} is not a directory"));
    }
    let mut repos = Vec::new();
    let mut wts = Vec::new();
    walk(root_path, 0, opts, &mut repos, &mut wts);

    let canon = |p: &Path| PathBuf::from(norm_path(p));
    let project = |c: &Path, via_worktree: bool| Project {
        repo: RepoRef { path: c.to_string_lossy().into(), name: dir_name(&c.to_string_lossy()), via_worktree },
        git: real_dir(&c.join(".git")),
        markers: opts.markers.iter().filter(|m| real_dir(&c.join(m))).map(|m| m.to_string()).collect(),
    };
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out: Vec<Project> = Vec::new();
    for r in repos {
        let c = canon(&r);
        if seen.insert(c.clone()) {
            out.push(project(&c, false));
        }
    }
    // Linked worktrees whose main repo lives outside the scanned root still
    // surface their repo — those are exactly the strays worth finding.
    for w in wts {
        let main = run(&w.to_string_lossy(), &["rev-parse", "--path-format=absolute", "--git-common-dir"]).ok().and_then(|common| {
            let common = PathBuf::from(common.trim());
            if common.file_name().map(|n| n == ".git").unwrap_or(false) {
                common.parent().map(canon).filter(|c| c.is_dir())
            } else {
                None
            }
        });
        match main {
            Some(c) => {
                if seen.insert(c.clone()) {
                    out.push(project(&c, true));
                }
            }
            // No main repository to report: the folder still counts if it has a marker.
            None => {
                let c = canon(&w);
                let p = project(&c, false);
                if !p.markers.is_empty() && seen.insert(c) {
                    out.push(p);
                }
            }
        }
    }
    out.sort_by_key(|p| p.repo.name.to_lowercase());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_track_states() {
        assert_eq!(parse_track("ahead 2, behind 3"), (2, 3, false));
        assert_eq!(parse_track("ahead 1"), (1, 0, false));
        assert_eq!(parse_track("gone"), (0, 0, true));
        assert_eq!(parse_track(""), (0, 0, false));
    }

    #[test]
    fn parses_worktree_list() {
        let out = "worktree /r\nHEAD aaaa\nbranch refs/heads/main\n\n\
                   worktree /r/wt\nHEAD bbbb\ndetached\nlocked in use\n\n\
                   worktree /r/gone\nHEAD cccc\nbranch refs/heads/refs/heads/odd\nprunable gitdir file points to non-existent location\n";
        let w = parse_worktrees(out);
        assert_eq!(w.len(), 3);
        assert_eq!(w[0].branch.as_deref(), Some("main"));
        assert!(w[1].detached && w[1].locked.as_deref() == Some("in use"));
        assert_eq!(w[2].branch.as_deref(), Some("refs/heads/odd"), "prefix must be stripped once, not repeatedly");
        assert!(w[2].prunable.is_some());
        assert!(parse_worktrees("worktree /bare\nbare\n").first().map(|w| w.bare).unwrap());
    }

    #[test]
    fn redacts_credentials_in_urls() {
        assert_eq!(redact_url("https://user:tok@github.com/o/r.git"), "https://github.com/o/r.git");
        assert_eq!(redact_url("https://github.com/o/r.git"), "https://github.com/o/r.git");
        assert_eq!(redact_url("git@github.com:o/r.git"), "git@github.com:o/r.git");
    }

    #[cfg(unix)]
    #[test]
    fn exec_times_out_instead_of_hanging() {
        let mut c = Command::new("sleep");
        c.arg("5");
        let t = Instant::now();
        let r = exec(c, Duration::from_millis(200));
        assert!(r.is_err() && t.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn exec_raw_limited_refuses_output_over_the_limit() {
        let mut c = Command::new("git");
        c.arg("--version");
        let full = exec_raw(c, Duration::from_secs(30)).unwrap().stdout;
        assert!(full.len() > 4);
        let mut c = Command::new("git");
        c.arg("--version");
        let r = exec_raw_limited(c, Duration::from_secs(30), 4);
        assert!(r.as_ref().is_err_and(|e| e.contains("larger than 4 bytes")), "{:?}", r.map(|o| o.stdout));
        let mut c = Command::new("git");
        c.arg("--version");
        assert_eq!(exec_raw_limited(c, Duration::from_secs(30), full.len()).unwrap().stdout, full, "exactly at the limit is fine");
    }

    #[test]
    fn is_inside_counts_the_root_itself_its_children_and_everything_under_a_filesystem_root() {
        let root = if cfg!(windows) { Path::new("C:/") } else { Path::new("/") };
        let under = if cfg!(windows) { Path::new("C:/Windows/System32/gh.exe") } else { Path::new("/usr/bin/gh") };
        assert!(is_inside(under, root), "everything is inside a filesystem root");
        assert!(is_inside(root, root));
        let tmp = std::env::temp_dir();
        assert!(is_inside(&tmp.join("a").join("b"), &tmp));
        assert!(!is_inside(&tmp.join("ab"), &tmp.join("a")), "a sibling that shares a prefix is not inside");
    }

    /// A link inside the root is inside it by its own path, even when it leads out; a link outside that leads in is inside by its target.
    #[cfg(unix)]
    #[test]
    fn is_inside_sees_links_in_both_directions() {
        let t = std::env::temp_dir().join(format!("wc-inside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let (repo, out) = (t.join("repo"), t.join("out"));
        std::fs::create_dir_all(repo.join("tools")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("real"), b"").unwrap();
        std::fs::write(repo.join("tools").join("planted"), b"").unwrap();
        std::os::unix::fs::symlink(out.join("real"), repo.join("tools").join("gh")).unwrap();
        std::os::unix::fs::symlink(repo.join("tools").join("planted"), out.join("elsewhere")).unwrap();
        assert!(is_inside(&repo.join("tools").join("gh"), &repo), "a link kept in the repository");
        assert!(is_inside(&out.join("elsewhere"), &repo), "a link that leads into the repository");
        assert!(!is_inside(&out.join("real"), &repo));
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn the_verbatim_prefix_is_stripped_and_a_network_path_keeps_its_two_slashes() {
        assert_eq!(plain_slashes(r"\\?\C:\repos\app"), "C:/repos/app");
        assert_eq!(plain_slashes(r"\\?\UNC\server\share\repos\app"), "//server/share/repos/app");
        assert_eq!(plain_slashes(r"\\?\unc\server\share"), "//server/share", "the prefix is not case sensitive");
        assert_eq!(plain_slashes(r"\\server\share\app"), "//server/share/app", "an ordinary UNC path is already right");
        assert_eq!(plain_slashes("/usr/bin"), "/usr/bin");
        assert_eq!(plain_slashes(r"\\?\é日本\x"), "é日本/x", "a multi-byte name right after the prefix is no problem");
        assert_eq!(plain_slashes(r"\\?\UNC"), "UNC", "not a network path without a server");
        assert!(is_inside(Path::new(r"\\?\UNC\server\share\a\b"), Path::new(r"\\server\share\a")), "both spellings of a network path agree");
    }
}
