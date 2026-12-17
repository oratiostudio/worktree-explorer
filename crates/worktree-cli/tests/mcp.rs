//! Drives the real `mcp` subcommand over stdio against throwaway repos.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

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

struct Fx {
    root: PathBuf,
    repo: PathBuf,
}

/// root/repo with an origin; the server is pointed at `root`.
fn fixture(name: &str) -> Fx {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("mcp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let repo = root.join("repo");
    let origin = root.join("origin.git");
    std::fs::create_dir_all(&repo).unwrap();
    g(&root, &["init", "-q", "--bare", origin.to_str().unwrap()]);
    g(&repo, &["init", "-q"]);
    // no background maintenance or gc: git can prune a worktree record a test is still building
    for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0")] {
        g(&repo, &["config", k, v]);
    }
    std::fs::write(repo.join(".gitignore"), ".env\nnode_modules\n").unwrap();
    std::fs::write(repo.join("a.txt"), "a").unwrap();
    g(&repo, &["add", "."]);
    g(&repo, &["commit", "-q", "-m", "init"]);
    g(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
    g(&repo, &["push", "-q", "-u", "origin", "main"]);
    g(&repo, &["remote", "set-head", "origin", "main"]);
    g(&repo, &["branch", "feature/merged"]);
    Fx { root, repo }
}

struct Client {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<String>,
    next_id: u64,
}

impl Client {
    fn start(root: &Path, writes: bool) -> Client {
        Client::start_roots(&[root], writes)
    }

    fn start_roots(roots: &[&Path], writes: bool) -> Client {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_worktree-explorer-cli"));
        cmd.arg("mcp");
        for r in roots {
            cmd.arg("--root").arg(r);
        }
        if writes {
            cmd.arg("--allow-writes");
        }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        let mut c = Client { child, stdin, rx, next_id: 1 };
        let init = c.request("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}));
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        c.notify("notifications/initialized");
        c
    }

    fn raw(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn recv(&mut self) -> Value {
        let l = self.rx.recv_timeout(Duration::from_secs(30)).expect("server reply");
        serde_json::from_str(&l).unwrap()
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.raw(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string());
        let r = self.recv();
        assert_eq!(r["id"], id);
        r
    }

    fn notify(&mut self, method: &str) {
        self.raw(&json!({"jsonrpc": "2.0", "method": method}).to_string());
    }

    /// Returns (isError, text).
    fn call(&mut self, tool: &str, args: Value) -> (bool, String) {
        let r = self.request("tools/call", json!({"name": tool, "arguments": args}));
        assert!(r.get("error").is_none(), "protocol error: {r}");
        (r["result"]["isError"].as_bool().unwrap(), r["result"]["content"][0]["text"].as_str().unwrap().to_string())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn names(r: &Value) -> Vec<String> {
    r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
}

fn branches(repo: &Path) -> String {
    let o = Command::new("git").arg("-C").arg(repo).args(["branch", "--format=%(refname:short)"]).output().unwrap();
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn has_lsof() -> bool {
    Command::new("lsof").arg("-v").output().is_ok()
}

#[test]
fn read_only_server_lists_only_read_tools() {
    let f = fixture("list-ro");
    let mut c = Client::start(&f.root, false);
    let r = c.request("tools/list", json!({}));
    assert_eq!(names(&r), READ_TOOL_NAMES);
    for t in r["result"]["tools"].as_array().unwrap() {
        assert_eq!(t["annotations"]["readOnlyHint"], true);
        assert_eq!(t["annotations"]["openWorldHint"], false);
        assert_eq!(t["inputSchema"]["additionalProperties"], false);
    }
}

const READ_TOOL_NAMES: [&str; 6] = ["list_repos", "repo_snapshot", "active_processes", "compare_file", "branch_evidence", "worktree_evidence"];

#[test]
fn write_server_lists_destructive_tools_with_hints() {
    let f = fixture("list-rw");
    let mut c = Client::start(&f.root, true);
    let r = c.request("tools/list", json!({}));
    let mut want: Vec<&str> = READ_TOOL_NAMES.to_vec();
    want.extend(["remove_worktree", "delete_branch", "prune_worktrees"]);
    assert_eq!(names(&r), want);
    for t in r["result"]["tools"].as_array().unwrap().iter().filter(|t| READ_TOOL_NAMES.contains(&t["name"].as_str().unwrap())) {
        assert_eq!(t["annotations"]["readOnlyHint"], true, "{}", t["name"]);
        assert_eq!(t["annotations"]["openWorldHint"], false, "{}", t["name"]);
        assert!(t["annotations"].get("destructiveHint").is_none(), "{}", t["name"]);
    }
    for t in r["result"]["tools"].as_array().unwrap().iter().filter(|t| !READ_TOOL_NAMES.contains(&t["name"].as_str().unwrap())) {
        assert_eq!(t["annotations"]["destructiveHint"], true, "{}", t["name"]);
        assert!(t["inputSchema"]["required"].as_array().unwrap().iter().any(|x| x == "reason"));
    }
}

#[test]
fn every_write_tool_refuses_in_read_only_mode() {
    let f = fixture("ro-refuse");
    let r = s(&f.repo).to_string();
    let mut c = Client::start(&f.root, false);
    let before = branches(&f.repo);
    for (tool, args) in [
        ("delete_branch", json!({"repo": r, "name": "feature/merged", "reason": "x"})),
        ("remove_worktree", json!({"repo": r, "path": r, "reason": "x"})),
        ("prune_worktrees", json!({"repo": r, "reason": "x"})),
    ] {
        let (is_err, text) = c.call(tool, args);
        assert!(is_err && text.contains("--allow-writes"), "{tool}: {text}");
    }
    assert_eq!(before, branches(&f.repo));
}

#[test]
fn there_is_no_fetch_tool_because_fetch_runs_helpers_named_in_repo_config() {
    let f = fixture("nofetch");
    let mut c = Client::start(&f.root, true);
    let r = c.request("tools/list", json!({}));
    assert!(r["result"]["tools"].as_array().unwrap().iter().all(|t| t["name"] != "fetch_repo"));
    let rr = c.request("tools/call", json!({"name": "fetch_repo", "arguments": {"repo": s(&f.repo), "reason": "x"}}));
    assert_eq!(rr["error"]["code"], -32602);
}

#[test]
fn list_and_snapshot_read_tools_work() {
    let f = fixture("read");
    let mut c = Client::start(&f.root, false);
    let (e, t) = c.call("list_repos", json!({}));
    assert!(!e && t.contains("\"name\": \"repo\""), "{t}");
    let (e, t) = c.call("repo_snapshot", json!({"repo": s(&f.repo)}));
    assert!(!e, "{t}");
    let v: Value = serde_json::from_str(&t).unwrap();
    assert_eq!(v["defaultBranch"], "main");
    assert!(v.get("graph").is_none());
    assert!(v["branches"].as_array().unwrap().iter().any(|b| b["name"] == "feature/merged"));
}

#[test]
fn repos_outside_the_roots_are_rejected() {
    let f = fixture("outside");
    let other = fixture("outside-other");
    let mut c = Client::start(&f.root, true);
    for (tool, args) in [
        ("repo_snapshot", json!({"repo": s(&other.repo)})),
        ("delete_branch", json!({"repo": s(&other.repo), "name": "feature/merged", "reason": "x"})),
        ("list_repos", json!({"root": s(&other.root)})),
    ] {
        let (is_err, text) = c.call(tool, args);
        assert!(is_err && (text.contains("not inside") || text.contains("not under")), "{tool}: {text}");
    }
    assert!(branches(&other.repo).contains("feature/merged"));
}

/// A linked worktree inside the root whose main repo lives elsewhere must not make that repo writable.
#[test]
fn a_worktree_inside_the_root_does_not_widen_the_allow_list_to_its_main_repo() {
    let f = fixture("bypass-root");
    let other = fixture("bypass-other");
    g(&other.repo, &["worktree", "add", "-q", "-b", "feat/linked", s(&f.root.join("linked"))]);
    let mut c = Client::start(&f.root, true);
    let (e, list) = c.call("list_repos", json!({}));
    assert!(!e && !list.contains(s(&other.repo)), "{list}");
    let (e, t) = c.call("delete_branch", json!({"repo": s(&other.repo), "name": "feature/merged", "reason": "x"}));
    assert!(e && t.contains("not under"), "{t}");
    assert!(branches(&other.repo).contains("feature/merged"));
}

/// A `.git` link inside the root that points at a repo elsewhere is not a repo of the root.
#[cfg(unix)]
#[test]
fn a_symlinked_dot_git_does_not_register_someone_elses_repo() {
    let f = fixture("symlink-root");
    let other = fixture("symlink-other");
    let evil = f.root.join("evil");
    std::fs::create_dir_all(&evil).unwrap();
    std::os::unix::fs::symlink(other.repo.join(".git"), evil.join(".git")).unwrap();
    let mut c = Client::start(&f.root, true);
    let (_, list) = c.call("list_repos", json!({}));
    assert!(!list.contains("evil"), "{list}");
    let (e, _) = c.call("delete_branch", json!({"repo": s(&evil), "name": "feature/merged", "reason": "x"}));
    assert!(e);
    assert!(branches(&other.repo).contains("feature/merged"));
}

#[test]
fn one_missing_root_does_not_disable_the_others() {
    let f = fixture("badroot");
    let missing = f.root.join("does-not-exist");
    let mut c = Client::start_roots(&[&missing, &f.root], false);
    let (e, t) = c.call("list_repos", json!({}));
    assert!(!e && t.contains("\"name\": \"repo\""), "{t}");
    let (e, _) = c.call("repo_snapshot", json!({"repo": s(&f.repo)}));
    assert!(!e);
    // only bad roots: a clear error, not a crash
    let mut c = Client::start_roots(&[&missing], false);
    let (e, _) = c.call("list_repos", json!({}));
    assert!(e);
}

#[test]
fn a_root_outside_and_a_root_that_does_not_exist_look_the_same() {
    let f = fixture("oracle");
    let mut c = Client::start(&f.root, false);
    let (_, a) = c.call("list_repos", json!({"root": "/etc"}));
    let (_, b) = c.call("list_repos", json!({"root": "/definitely/not/here"}));
    assert_eq!(a, b);
}

#[test]
fn a_null_or_object_id_is_an_invalid_request() {
    let f = fixture("badid");
    let mut c = Client::start(&f.root, false);
    c.raw(r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#);
    assert_eq!(c.recv()["error"]["code"], -32600);
    c.raw(r#"{"jsonrpc":"2.0","id":{"a":1},"method":"ping"}"#);
    assert_eq!(c.recv()["error"]["code"], -32600);
}

#[test]
fn delete_branch_needs_a_reason_then_succeeds_for_merged_work() {
    let f = fixture("reason");
    let mut c = Client::start(&f.root, true);
    let (e, t) = c.call("delete_branch", json!({"repo": s(&f.repo), "name": "feature/merged"}));
    assert!(e && t.contains("reason"), "{t}");
    assert!(branches(&f.repo).contains("feature/merged"));
    let (e, t) = c.call("delete_branch", json!({"repo": s(&f.repo), "name": "feature/merged", "reason": "merged"}));
    assert!(!e && t.contains("undo"), "{t}");
    assert!(!branches(&f.repo).contains("feature/merged"));
}

#[test]
fn compare_file_returns_states_and_diffs_without_full_content() {
    let f = fixture("compare");
    let a = f.root.join("wt-a");
    let b = f.root.join("wt-b");
    g(&f.repo, &["worktree", "add", "-q", "-b", "a", s(&a)]);
    g(&f.repo, &["worktree", "add", "-q", "-b", "b", s(&b)]);
    std::fs::write(a.join("a.txt"), "changed").unwrap();
    std::fs::remove_file(b.join("a.txt")).unwrap();
    let mut c = Client::start(&f.root, false);
    let (e, t) = c.call("compare_file", json!({"repo": s(&f.repo), "path": "a.txt"}));
    assert!(!e, "{t}");
    let v: Value = serde_json::from_str(&t).unwrap();
    let rows = v["versions"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["state"], "subject");
    let ra = rows.iter().find(|r| r["name"] == "wt-a").unwrap();
    assert_eq!(ra["state"], "differs");
    assert!(ra["diff"].as_str().unwrap().contains("+changed"), "{ra}");
    assert!(ra.get("text").is_none(), "full content is not returned");
    assert_eq!(rows.iter().find(|r| r["name"] == "wt-b").unwrap()["state"], "missing");

    // committed source ignores the uncommitted edit
    let (e, t) = c.call("compare_file", json!({"repo": s(&f.repo), "path": "a.txt", "source": "committed"}));
    assert!(!e, "{t}");
    assert!(t.contains("\"identical\""), "{t}");

    // bad input is refused
    for args in [
        json!({"repo": s(&f.repo), "path": "../x"}),
        json!({"repo": s(&f.repo), "path": "a.txt", "source": "nope"}),
        json!({"repo": s(&f.repo), "path": "a.txt", "from": s(&f.root)}),
    ] {
        let (e, _) = c.call("compare_file", args.clone());
        assert!(e, "{args}");
    }
    // a repo outside the roots is refused like every other tool
    let (e, _) = c.call("compare_file", json!({"repo": "/", "path": "a.txt"}));
    assert!(e);
}

// ---- the same refusals as the app, reached through MCP ----

fn add_worktree(f: &Fx, name: &str) -> PathBuf {
    let wt = f.root.join(name);
    g(&f.repo, &["worktree", "add", "-q", "-b", &format!("feat/{name}"), s(&wt)]);
    wt
}

#[test]
fn refuses_dirty_worktree() {
    let f = fixture("dirty");
    let wt = add_worktree(&f, "wt-dirty");
    std::fs::write(wt.join("scratch.txt"), "x").unwrap();
    let mut c = Client::start(&f.root, true);
    let (e, t) = c.call("remove_worktree", json!({"repo": s(&f.repo), "path": s(&wt), "reason": "x"}));
    assert!(e, "{t}");
    assert!(wt.join("scratch.txt").exists());
}

#[test]
fn refuses_unpushed_work() {
    let f = fixture("unpushed");
    let wt = add_worktree(&f, "wt-unpushed");
    std::fs::write(wt.join("b.txt"), "b").unwrap();
    g(&wt, &["add", "."]);
    g(&wt, &["commit", "-q", "-m", "wip"]);
    let mut c = Client::start(&f.root, true);
    let (e, _) = c.call("remove_worktree", json!({"repo": s(&f.repo), "path": s(&wt), "reason": "x"}));
    assert!(e);
    assert!(wt.exists());
    let (e, _) = c.call("delete_branch", json!({"repo": s(&f.repo), "name": "feat/wt-unpushed", "reason": "x"}));
    assert!(e);
    assert!(branches(&f.repo).contains("feat/wt-unpushed"));
}

#[test]
fn refuses_ignored_env_file() {
    let f = fixture("env");
    let wt = add_worktree(&f, "wt-env");
    std::fs::write(wt.join(".env"), "SECRET=1").unwrap();
    let mut c = Client::start(&f.root, true);
    let (e, t) = c.call("remove_worktree", json!({"repo": s(&f.repo), "path": s(&wt), "reason": "x"}));
    assert!(e && t.contains(".env"), "{t}");
    assert!(wt.join(".env").exists());
}

#[test]
fn refuses_worktree_with_a_live_process() {
    if !has_lsof() {
        return;
    }
    let f = fixture("live");
    let wt = add_worktree(&f, "wt-live");
    let mut sleeper = Command::new("sleep").arg("60").current_dir(&wt).spawn().unwrap();
    let mut c = Client::start(&f.root, true);
    let (e, t) = c.call("remove_worktree", json!({"repo": s(&f.repo), "path": s(&wt), "reason": "x"}));
    let _ = sleeper.kill();
    let _ = sleeper.wait();
    assert!(e && t.contains("still in use by"), "{t}");
    assert!(wt.exists());
}

#[test]
fn refuses_main_checkout_and_unknown_worktree() {
    let f = fixture("main");
    let mut c = Client::start(&f.root, true);
    let (e, _) = c.call("remove_worktree", json!({"repo": s(&f.repo), "path": s(&f.repo), "reason": "x"}));
    assert!(e);
    assert!(f.repo.join("a.txt").exists());
    let (e, t) = c.call("remove_worktree", json!({"repo": s(&f.repo), "path": s(&f.root), "reason": "x"}));
    assert!(e && t.contains("not a worktree"), "{t}");
}

#[test]
fn clean_worktree_is_removed_when_checks_pass() {
    if !has_lsof() {
        return;
    }
    let f = fixture("clean");
    let wt = add_worktree(&f, "wt-clean");
    let mut c = Client::start(&f.root, true);
    let (e, t) = c.call("remove_worktree", json!({"repo": s(&f.repo), "path": s(&wt), "reason": "done"}));
    assert!(!e, "{t}");
    assert!(!wt.exists());
}

// ---- evidence tools (read-only) ----

/// Everything a read-only tool must leave alone: every ref, HEAD, the packed-refs and config files, the index bytes of the main checkout
/// and each linked worktree, and the main checkout's working-tree status (tracked changes, untracked and ignored files).
fn repo_state(repo: &Path) -> (String, String, Vec<(PathBuf, Vec<u8>)>) {
    let git_out = |args: &[&str]| {
        // --no-optional-locks: taking the snapshot must not refresh (rewrite) the index itself
        let o = Command::new("git").arg("--no-optional-locks").arg("-C").arg(repo).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}");
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let mut files = vec![repo.join(".git/index"), repo.join(".git/packed-refs"), repo.join(".git/config")];
    if let Ok(rd) = std::fs::read_dir(repo.join(".git/worktrees")) {
        let mut wts: Vec<PathBuf> = rd.map(|e| e.unwrap().path()).collect();
        wts.sort();
        for w in wts {
            files.push(w.join("index"));
            files.push(w.join("HEAD"));
            files.push(w.join("config.worktree"));
        }
    }
    let mut bytes: Vec<(PathBuf, Vec<u8>)> = files
        .into_iter()
        .map(|p| {
            let b = std::fs::read(&p).unwrap_or_default();
            (p, b)
        })
        .collect();
    let refs = git_out(&["for-each-ref", "--format=%(objectname) %(refname) %(symref)"]);
    let head = std::fs::read_to_string(repo.join(".git/HEAD")).unwrap();
    let status = git_out(&["status", "--porcelain=v2", "--branch", "--untracked-files=all", "--ignored=matching"]);
    bytes.push((PathBuf::from("<git status>"), status.into_bytes()));
    (refs, head, bytes)
}

/// Each guard in `repo_state` catches a change to what it covers (a config write, a packed-refs rewrite, a working-tree edit).
#[test]
fn repo_state_notices_config_packed_refs_and_working_tree_changes() {
    let f = fixture("state");
    let base = repo_state(&f.repo);
    g(&f.repo, &["config", "x.y", "z"]);
    assert_ne!(base, repo_state(&f.repo), "a config write");
    g(&f.repo, &["config", "--unset", "x.y"]);
    let base = repo_state(&f.repo);
    g(&f.repo, &["pack-refs", "--all"]);
    assert_ne!(base, repo_state(&f.repo), "a packed-refs rewrite");
    let base = repo_state(&f.repo);
    std::fs::write(f.repo.join("a.txt"), "changed").unwrap();
    assert_ne!(base, repo_state(&f.repo), "a tracked-file edit");
    std::fs::write(f.repo.join("a.txt"), "a").unwrap();
    let base = repo_state(&f.repo);
    std::fs::write(f.repo.join(".env"), "SECRET=1").unwrap();
    assert_ne!(base, repo_state(&f.repo), "a new ignored file");
}

/// Parses an evidence result and checks the top-level shape: verdict and reasons first, evidence nested.
fn evidence(text: &str) -> Value {
    assert!(text.trim_start().starts_with("{\n  \"verdict\": "), "verdict first: {text}");
    let v: Value = serde_json::from_str(text).unwrap();
    assert!(v["reasons"].is_array() && v["evidence"].is_object() && v["responseTruncated"] == false, "{v}");
    v
}

/// A fixture with: `feat/squash`, squash-merged into main and pushed; `feat/unique`, a local commit found nowhere else.
fn evidence_fixture(name: &str) -> Fx {
    let f = fixture(name);
    g(&f.repo, &["checkout", "-q", "-b", "feat/squash"]);
    std::fs::write(f.repo.join("s.txt"), "one").unwrap();
    g(&f.repo, &["add", "."]);
    g(&f.repo, &["commit", "-q", "-m", "s1"]);
    std::fs::write(f.repo.join("s.txt"), "two").unwrap();
    g(&f.repo, &["commit", "-q", "-am", "s2"]);
    g(&f.repo, &["checkout", "-q", "main"]);
    g(&f.repo, &["merge", "-q", "--squash", "feat/squash"]);
    g(&f.repo, &["commit", "-q", "-m", "squashed"]);
    g(&f.repo, &["push", "-q", "origin", "main"]);
    g(&f.repo, &["checkout", "-q", "-b", "feat/unique"]);
    std::fs::write(f.repo.join("u.txt"), "u").unwrap();
    g(&f.repo, &["add", "."]);
    g(&f.repo, &["commit", "-q", "-m", "unique"]);
    g(&f.repo, &["checkout", "-q", "main"]);
    f
}

#[test]
fn branch_evidence_gives_verdicts_without_writes_enabled() {
    let f = evidence_fixture("bev");
    let before = repo_state(&f.repo);
    let mut c = Client::start(&f.root, false);
    let repo = s(&f.repo);
    for (branch, want) in [("feat/squash", "allOnDefault"), ("feature/merged", "allOnDefault"), ("feat/unique", "uniqueWork"), ("no/such-branch", "unknown")] {
        let (e, t) = c.call("branch_evidence", json!({"repo": repo, "branch": branch}));
        assert!(!e, "{branch}: {t}");
        let v = evidence(&t);
        assert_eq!(v["verdict"], want, "{branch}: {t}");
        assert_eq!(v["evidence"]["branch"], branch);
        assert!(v["evidence"]["mergedPr"].is_null(), "no GitHub lookup");
    }
    // the squash-merged branch is proved by content, and its unique commits are listed
    let (_, t) = c.call("branch_evidence", json!({"repo": repo, "branch": "feat/squash"}));
    let v = evidence(&t);
    assert_eq!(v["evidence"]["commits"].as_array().unwrap().len(), 2, "{t}");
    assert!(v["evidence"]["files"].as_array().unwrap().iter().all(|f| f["identicalOnDefault"] == true), "{t}");
    drop(c);
    assert_eq!(before, repo_state(&f.repo), "the repository changed");
}

#[test]
fn worktree_evidence_gives_verdicts_and_changes_nothing() {
    let f = fixture("wev");
    let clean = add_worktree(&f, "wt-clean");
    let dirty = add_worktree(&f, "wt-dirty");
    std::fs::write(dirty.join("scratch.txt"), "x").unwrap();
    let before = repo_state(&f.repo);
    let dirty_files_before = std::fs::read_dir(&dirty).unwrap().count();
    let mut c = Client::start(&f.root, false);
    let repo = s(&f.repo);
    // the main checkout is always unknown (and its branch is the default branch itself, so that is unknown too)
    for (path, want, branch_want) in [(s(&clean), "superseded", "allOnDefault"), (s(&dirty), "superseded-but-dirty", "allOnDefault"), (repo, "unknown", "unknown")] {
        let (e, t) = c.call("worktree_evidence", json!({"repo": repo, "path": path}));
        assert!(!e, "{path}: {t}");
        let v = evidence(&t);
        assert_eq!(v["verdict"], want, "{path}: {t}");
        assert!(v["evidence"].get("verdict").is_none(), "the verdict is lifted, not duplicated");
        assert_eq!(v["evidence"]["branchEvidence"]["verdict"], branch_want, "{t}");
    }
    let (_, t) = c.call("worktree_evidence", json!({"repo": repo, "path": s(&dirty)}));
    let v = evidence(&t);
    assert_eq!(v["evidence"]["changes"]["untracked"], json!(["scratch.txt"]), "{t}");
    let (_, t) = c.call("worktree_evidence", json!({"repo": repo, "path": repo}));
    assert!(evidence(&t)["reasons"].as_array().unwrap().iter().any(|r| r == "main checkout"), "{t}");
    drop(c);
    assert_eq!(before, repo_state(&f.repo), "the repository changed");
    assert!(dirty.join("scratch.txt").exists() && clean.exists());
    assert_eq!(dirty_files_before, std::fs::read_dir(&dirty).unwrap().count());
}

/// A worktree git registers for an allowed repository, but whose folder is outside the server's roots: the verdict, reasons and counts
/// are given, the names of its uncommitted files are not. The same worktree inside the roots is unaffected.
#[test]
fn a_worktree_outside_the_roots_gets_a_verdict_and_counts_but_no_file_names() {
    let f = fixture("ev-outside");
    let outside = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("mcp-ev-outside-elsewhere-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&outside);
    std::fs::create_dir_all(&outside).unwrap();
    let wt = outside.join("wt-far");
    g(&f.repo, &["worktree", "add", "-q", "-b", "feat/far", s(&wt)]);
    let clean = outside.join("wt-far-clean");
    g(&f.repo, &["worktree", "add", "-q", "-b", "feat/far-clean", s(&clean)]);
    let inside = add_worktree(&f, "wt-near");
    for w in [&wt, &inside] {
        std::fs::write(w.join("secret-plan.txt"), "x").unwrap();
        std::fs::write(w.join("second-untracked.txt"), "x").unwrap();
        std::fs::write(w.join("a.txt"), "changed").unwrap();
        std::fs::write(w.join(".env"), "ignored").unwrap();
    }
    let before = repo_state(&f.repo);
    let mut c = Client::start(&f.root, false);
    let repo = s(&f.repo);

    let (e, t) = c.call("worktree_evidence", json!({"repo": repo, "path": s(&wt)}));
    assert!(!e, "{t}");
    let v = evidence(&t);
    assert_eq!(v["verdict"], "superseded-but-dirty", "{t}");
    let ch = &v["evidence"]["changes"];
    assert_eq!((&ch["trackedTotal"], &ch["untrackedTotal"], &ch["ignoredCount"]), (&json!(1), &json!(2), &json!(1)), "{t}");
    assert_eq!(v["evidence"]["outsideRoots"], true, "{t}");
    assert!(ch.get("tracked").is_none() && ch.get("untracked").is_none(), "{t}");
    assert!(ch["namesWithheld"].as_str().is_some_and(|n| n.contains("outside the folders")), "{t}");
    for name in ["secret-plan", "second-untracked", "a.txt", ".env"] {
        assert!(!t.contains(name), "{name} leaked: {t}");
    }
    assert_eq!(v["evidence"]["branchEvidence"]["verdict"], "allOnDefault", "branch evidence is the repository's and stays: {t}");

    // inside the roots nothing is withheld
    let (e, t) = c.call("worktree_evidence", json!({"repo": repo, "path": s(&inside)}));
    assert!(!e, "{t}");
    let ch = &evidence(&t)["evidence"]["changes"];
    assert_eq!(ch["untracked"], json!(["second-untracked.txt", "secret-plan.txt"]), "{t}");
    assert_eq!(ch["tracked"][0]["path"], "a.txt", "{t}");
    assert!(ch.get("namesWithheld").is_none() && evidence(&t)["evidence"].get("outsideRoots").is_none(), "{t}");
    assert_eq!((&ch["trackedTotal"], &ch["untrackedTotal"]), (&json!(1), &json!(2)), "{t}");

    // a clean worktree outside the roots is still plainly superseded, with zero counts
    let (_, t) = c.call("worktree_evidence", json!({"repo": repo, "path": s(&clean)}));
    let v = evidence(&t);
    assert_eq!(v["verdict"], "superseded", "{t}");
    assert_eq!((&v["evidence"]["changes"]["trackedTotal"], &v["evidence"]["changes"]["untrackedTotal"]), (&json!(0), &json!(0)), "{t}");
    drop(c);
    assert_eq!(before, repo_state(&f.repo), "the repository changed");
    let _ = std::fs::remove_dir_all(&outside);
}

/// Through the real binary, an oversized result is cut at the lists the call site names: core's own flags for those lists are set, the
/// verdict stays first, and the text is valid JSON within the 200000-byte cap.
#[test]
fn oversized_evidence_is_cut_through_the_real_call_sites() {
    const CAP: usize = 200_000;
    const N: usize = 2000; // exactly core's MAX_FILES, so core itself cuts nothing and every truncated flag below was set by the front end
    let f = fixture("ev-big");
    let wt = add_worktree(&f, "wt-big");
    let names: Vec<String> = (0..N).map(|i| format!("{i:04}-{}.txt", "x".repeat(80))).collect();
    for n in &names {
        std::fs::write(wt.join(n), "1").unwrap();
    }
    g(&wt, &["add", "."]);
    g(&wt, &["commit", "-q", "-m", "many files"]);
    let mut c = Client::start(&f.root, false);
    let repo = s(&f.repo);

    let parse_cut = |t: &str| -> Value {
        assert!(t.len() <= CAP, "{} bytes", t.len());
        assert!(t.trim_start().starts_with("{\n  \"verdict\": "), "verdict first: {}", &t[..200.min(t.len())]);
        let v: Value = serde_json::from_str(t).expect("valid JSON");
        assert_eq!(v["responseTruncated"], true);
        assert!(v["verdict"].is_string() && v["reasons"].is_array());
        v
    };

    let (e, t) = c.call("branch_evidence", json!({"repo": repo, "branch": "feat/wt-big"}));
    assert!(!e, "{t}");
    let v = parse_cut(&t);
    assert_eq!(v["verdict"], "uniqueWork");
    let kept = v["evidence"]["files"].as_array().unwrap().len();
    assert!(kept < N);
    assert_eq!(v["evidence"]["filesTruncated"], true);
    assert_eq!(v["truncation"]["removedEntries"]["/files"], N - kept);

    // now dirty every committed file: the worktree result carries both the branch's file list and the tracked changes
    for n in &names {
        std::fs::write(wt.join(n), "2").unwrap();
    }
    let (e, t) = c.call("worktree_evidence", json!({"repo": repo, "path": s(&wt)}));
    assert!(!e, "{t}");
    let v = parse_cut(&t);
    assert_eq!(v["verdict"], "unique-work", "{}", &t[..500.min(t.len())]);
    let ev = &v["evidence"];
    let (files, tracked) = (ev["branchEvidence"]["files"].as_array().unwrap().len(), ev["changes"]["tracked"].as_array().unwrap().len());
    assert!(files < N && tracked < N, "{files} {tracked}");
    assert_eq!(ev["branchEvidence"]["filesTruncated"], true);
    assert_eq!(ev["changes"]["truncated"], true);
    assert_eq!(v["truncation"]["removedEntries"]["/branchEvidence/files"], N - files);
    assert_eq!(v["truncation"]["removedEntries"]["/changes/tracked"], N - tracked);
}

#[test]
fn evidence_tools_refuse_bad_input_as_tool_errors() {
    let f = fixture("ev-refuse");
    let other = fixture("ev-refuse-other");
    let other_wt = add_worktree(&other, "wt-other");
    let before = repo_state(&f.repo);
    let other_before = repo_state(&other.repo);
    let mut c = Client::start(&f.root, false);
    let repo = s(&f.repo);
    for (tool, args, why) in [
        // repo outside the roots: the same refusal as every other tool
        ("branch_evidence", json!({"repo": s(&other.repo), "branch": "feature/merged"}), "not under"),
        ("worktree_evidence", json!({"repo": s(&other.repo), "path": s(&other_wt)}), "not under"),
        ("branch_evidence", json!({"repo": s(&f.root), "branch": "main"}), "not under"),
        // an option-looking or malformed branch name is refused by core, before git sees it
        ("branch_evidence", json!({"repo": repo, "branch": "-D"}), "option"),
        ("branch_evidence", json!({"repo": repo, "branch": "a..b"}), "branch"),
        ("branch_evidence", json!({"repo": repo, "branch": ""}), "required"),
        // a path that is not a registered worktree of this repo
        ("worktree_evidence", json!({"repo": repo, "path": s(&f.root)}), "not a registered worktree"),
        ("worktree_evidence", json!({"repo": repo, "path": s(&other.repo)}), "not a registered worktree"),
        ("worktree_evidence", json!({"repo": repo, "path": s(&other_wt)}), "not a registered worktree"),
        ("worktree_evidence", json!({"repo": repo, "path": s(&f.root.join("nope"))}), "not a registered worktree"),
        // missing or mistyped arguments
        ("branch_evidence", json!({"repo": repo}), "required"),
        ("worktree_evidence", json!({"repo": repo, "path": 7}), "must be a string"),
    ] {
        let (e, t) = c.call(tool, args.clone());
        assert!(e && t.contains(why), "{tool} {args}: {t}");
    }
    // the server is still alive and answering
    assert_eq!(c.request("ping", json!({}))["result"], json!({}));
    drop(c);
    assert_eq!(before, repo_state(&f.repo));
    assert_eq!(other_before, repo_state(&other.repo));
}

#[test]
fn evidence_tools_take_no_extra_acknowledgement_or_force_arguments() {
    let f = fixture("ev-extra");
    let wt = add_worktree(&f, "wt-x");
    for writes in [false, true] {
        let mut c = Client::start(&f.root, writes);
        let r = c.request("tools/list", json!({}));
        for name in ["branch_evidence", "worktree_evidence"] {
            let t = r["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("{name} listed"));
            assert_eq!(t["annotations"]["readOnlyHint"], true);
            assert_eq!(t["annotations"]["openWorldHint"], false);
            assert_eq!(t["inputSchema"]["additionalProperties"], false);
            let props: Vec<&String> = t["inputSchema"]["properties"].as_object().unwrap().keys().collect();
            assert_eq!(props.len(), 2, "{name}: {props:?}");
            assert!(!t["inputSchema"]["required"].as_array().unwrap().iter().any(|x| x == "reason"));
            let d = t["description"].as_str().unwrap();
            assert!(d.contains("no network call") && d.contains("advice, not permission") && d.contains("unknown means keep"), "{name}: {d}");
        }
        let repo = s(&f.repo);
        for extra in [json!({"reason": "x"}), json!({"force": true}), json!({"acknowledge": true}), json!({"prCheck": true})] {
            let mut b = json!({"repo": repo, "branch": "feature/merged"});
            let mut w = json!({"repo": repo, "path": s(&wt)});
            for (k, v) in extra.as_object().unwrap() {
                b[k] = v.clone();
                w[k] = v.clone();
            }
            for (tool, args) in [("branch_evidence", b), ("worktree_evidence", w)] {
                let (e, t) = c.call(tool, args.clone());
                assert!(e && t.contains("unexpected argument"), "{tool} {args}: {t}");
            }
        }
        // non-object arguments are refused too
        let (e, _) = c.call("branch_evidence", json!("feature/merged"));
        assert!(e);
        // and the plain call works in both modes
        let (e, t) = c.call("branch_evidence", json!({"repo": repo, "branch": "feature/merged"}));
        assert!(!e, "{t}");
    }
}

// ---- protocol behaviour ----

#[test]
fn protocol_edge_cases() {
    let f = fixture("proto");
    let mut c = Client::start(&f.root, false);
    assert_eq!(c.request("ping", json!({}))["result"], json!({}));
    assert_eq!(c.request("nope/nothing", json!({}))["error"]["code"], -32601);
    let r = c.request("tools/call", json!({"name": "rm_rf", "arguments": {}}));
    assert_eq!(r["error"]["code"], -32602);
    c.raw("not json");
    assert_eq!(c.recv()["error"]["code"], -32700);
    c.raw("[]");
    assert_eq!(c.recv()["error"]["code"], -32600);
    // a notification never gets a reply: the next response must belong to the next request
    c.notify("notifications/whatever");
    assert_eq!(c.request("ping", json!({}))["result"], json!({}));
}

#[test]
fn unsupported_protocol_version_gets_the_latest_supported() {
    let f = fixture("ver");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_worktree-explorer-cli"));
    let mut child = cmd.arg("mcp").arg("--root").arg(&f.root).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "1999-01-01"}})).unwrap();
    drop(stdin);
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["result"]["protocolVersion"], "2025-06-18");
    let _ = child.wait();
}
