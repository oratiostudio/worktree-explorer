//! Model Context Protocol server over stdio (newline-delimited JSON-RPC 2.0).
//!
//! Hand-written on purpose: it needs four methods, and a protocol crate would be a large new
//! dependency inside a security-sensitive tool. Safety is not implemented here: every write goes
//! through `worktree-core`, which re-verifies at execution time. This layer only decides
//! *whether a write is attempted* (read-only by default) and *which repos may be named*.

use crate::same_path;
use serde_json::{json, Value};
use std::io::{BufRead, Read, Write};
use worktree_core::actions;
use worktree_core::compare::{self, FileState, Source};
use worktree_core::evidence;
use worktree_core::git;
use worktree_core::proc;

const SUPPORTED: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_LINE: u64 = 1024 * 1024;
const MAX_RESULT_BYTES: usize = 200_000;

pub struct Config {
    pub roots: Vec<String>,
    pub allow_writes: bool,
}

pub fn serve_stdio(o: &crate::Opts, err: &mut dyn Write) -> Result<(), String> {
    let roots = resolve_roots(&o.roots, std::env::var_os("WORKTREE_EXPLORER_ROOT"));
    let cfg = Config { roots, allow_writes: o.allow_writes };
    let _ = writeln!(
        err,
        "worktree-explorer mcp: {} (roots: {})",
        if cfg.allow_writes { "WRITES ENABLED" } else { "read-only" },
        cfg.roots.join(", ")
    );
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve(stdin.lock(), &mut stdout.lock(), err, &cfg)
}

/// `--root` wins; then `WORKTREE_EXPLORER_ROOT` (a path list; lets an installer set it without
/// building arguments); then `~/GitHub`.
fn resolve_roots(flags: &[String], env: Option<std::ffi::OsString>) -> Vec<String> {
    if !flags.is_empty() {
        return flags.to_vec();
    }
    let from_env: Vec<String> = env
        .map(|v| std::env::split_paths(&v).filter(|p| !p.as_os_str().is_empty()).map(|p| p.to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    if from_env.is_empty() {
        vec![crate::default_root()]
    } else {
        from_env
    }
}

/// Repos that may be named by a client: found under a configured root, resolving (after symlinks)
/// to a location inside that root. Repos reachable only through a linked worktree, or through a
/// `.git` that points elsewhere, are left out: the GUI lists those as strays, but a tool an AI
/// can call must not act outside the folders it was given.
fn discover_allowed(roots: &[String]) -> Result<Vec<git::RepoRef>, String> {
    let mut all: Vec<git::RepoRef> = Vec::new();
    let mut failures = Vec::new();
    for r in roots {
        let Ok(canon_root) = std::fs::canonicalize(r) else {
            failures.push(format!("{r}: not a readable folder"));
            continue;
        };
        match git::discover(r) {
            Ok(found) => {
                for repo in found {
                    let inside = std::fs::canonicalize(&repo.path).map(|c| c.starts_with(&canon_root)).unwrap_or(false);
                    if !repo.via_worktree && inside && !all.iter().any(|a| a.path == repo.path) {
                        all.push(repo);
                    }
                }
            }
            Err(e) => failures.push(e),
        }
    }
    if all.is_empty() && !failures.is_empty() {
        return Err(failures.join("; "));
    }
    Ok(all)
}

pub fn serve(mut input: impl BufRead, out: &mut dyn Write, log: &mut dyn Write, cfg: &Config) -> Result<(), String> {
    let mut server = Server { cfg, allowed: None };
    loop {
        let mut buf = Vec::new();
        let n = (&mut input).take(MAX_LINE + 1).read_until(b'\n', &mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(());
        }
        if buf.len() as u64 > MAX_LINE {
            send(out, &error_response(Value::Null, -32600, "message too large"))?;
            return Err("input line exceeded 1 MiB".into());
        }
        let line = String::from_utf8_lossy(&buf);
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = server.handle(line.trim(), log) {
            send(out, &reply)?;
        }
    }
}

fn send(out: &mut dyn Write, v: &Value) -> Result<(), String> {
    writeln!(out, "{v}").and_then(|_| out.flush()).map_err(|e| e.to_string())
}

fn error_response(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn result_response(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

struct Server<'a> {
    cfg: &'a Config,
    /// Repos discovered under the configured roots (lazy, refreshed by list_repos).
    allowed: Option<Vec<git::RepoRef>>,
}

impl Server<'_> {
    fn handle(&mut self, line: &str, log: &mut dyn Write) -> Option<Value> {
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => return Some(error_response(Value::Null, -32700, "parse error")),
        };
        if !msg.is_object() {
            return Some(error_response(Value::Null, -32600, "batches and non-objects are not supported"));
        }
        let id = msg.get("id").cloned();
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            return None; // a response from the client, or junk: nothing to answer
        };
        let Some(id) = id else {
            return None; // notification (e.g. notifications/initialized): never answered
        };
        if id.is_null() || !(id.is_string() || id.is_number()) {
            return Some(error_response(Value::Null, -32600, "id must be a string or a number"));
        }
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        Some(match method {
            "initialize" => {
                let want = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
                let version = if SUPPORTED.contains(&want) { want } else { SUPPORTED[0] };
                result_response(
                    id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "worktree-explorer", "version": env!("CARGO_PKG_VERSION")},
                        "instructions": if self.cfg.allow_writes {
                            "Inspect repos first. Write tools re-check safety and refuse unsafe work; never retry a refusal with a different trick, report it."
                        } else {
                            "Read-only: inspect repos, worktrees, branches and live processes. Cleanup tools are not enabled."
                        }
                    }),
                )
            }
            "ping" => result_response(id, json!({})),
            "tools/list" => result_response(id, json!({"tools": tool_list(self.cfg.allow_writes)})),
            "tools/call" => match self.call(&params, log) {
                Ok(v) => result_response(id, v),
                Err((code, m)) => error_response(id, code, &m),
            },
            other => error_response(id, -32601, &format!("method not found: {other}")),
        })
    }

    fn call(&mut self, params: &Value, log: &mut dyn Write) -> Result<Value, (i32, String)> {
        let name = params.get("name").and_then(Value::as_str).ok_or((-32602, "missing tool name".to_string()))?;
        let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
        let is_write = WRITE_TOOLS.contains(&name);
        if !is_write && !READ_TOOLS.contains(&name) {
            return Err((-32602, format!("unknown tool: {name}")));
        }
        let outcome = if is_write && !self.cfg.allow_writes {
            Err("writes are disabled; the server must be started with --allow-writes".to_string())
        } else {
            self.run_tool(name, &args, log)
        };
        Ok(match outcome {
            Ok((text, is_error)) => tool_result(&text, is_error),
            Err(m) => tool_result(&m, true),
        })
    }

    fn run_tool(&mut self, name: &str, args: &Value, log: &mut dyn Write) -> Result<(String, bool), String> {
        match name {
            "list_repos" => {
                let roots = match arg_opt(args, "root")? {
                    Some(r) => vec![self.root_within_config(&r)?],
                    None => self.cfg.roots.clone(),
                };
                let all = discover_allowed(&roots)?;
                if arg_opt(args, "root")?.is_none() {
                    self.allowed = Some(all.clone());
                }
                json_text(&all)
            }
            "repo_snapshot" => {
                let repo = self.repo(args)?;
                let mut v = serde_json::to_value(git::snapshot(&repo)?).map_err(|e| e.to_string())?;
                if let Some(o) = v.as_object_mut() {
                    o.remove("graph"); // drawing data; large and no use to a model
                }
                json_text(&v)
            }
            "active_processes" => {
                let repo = self.repo(args)?;
                if !proc::available() {
                    return Err("process detection is unavailable here (needs `lsof`)".into());
                }
                let paths: Vec<String> = git::snapshot(&repo)?.worktrees.into_iter().map(|w| w.path).collect();
                json_text(&proc::active(&paths)?)
            }
            "compare_file" => {
                let repo = self.repo(args)?;
                let path = arg_req(args, "path")?;
                let from = arg_opt(args, "from")?.unwrap_or_else(|| repo.clone());
                let source = match arg_opt(args, "source")?.as_deref() {
                    None | Some("workingTree") => Source::WorkingTree,
                    Some("committed") => Source::Committed,
                    Some(_) => return Err("`source` must be \"workingTree\" or \"committed\"".into()),
                };
                let c = compare::file_versions(&repo, &from, &path, source)?;
                let subject_text = c.versions.first().and_then(|v| v.text.clone());
                // Text is returned as a unified diff per differing worktree, not as full copies.
                let versions: Vec<Value> = c
                    .versions
                    .iter()
                    .map(|v| {
                        let diff = match (&subject_text, &v.text) {
                            (Some(a), Some(b)) if v.state == FileState::Differs => Some(compare::unified_diff(a, b, "subject", &v.name)),
                            _ => None,
                        };
                        json!({
                            "worktree": v.worktree, "name": v.name, "state": v.state, "tracking": v.tracking,
                            "size": v.size, "blocked": v.blocked, "reason": v.reason,
                            "diff": diff.as_ref().map(|d| d.text.as_str()), "diffTruncated": diff.as_ref().map(|d| d.truncated),
                        })
                    })
                    .collect();
                json_text(&json!({
                    "subject": c.subject, "path": c.path, "source": c.source,
                    "skippedWorktrees": c.skipped_worktrees, "versions": versions,
                }))
            }
            // Evidence tools: read-only, nothing logged (like the other read tools), and no network call (the CLI does not enable
            // `pr-merge-check`). A core `Err` (an invalid branch name, a path that is not a registered worktree) is a tool error.
            "branch_evidence" => {
                only_args(args, &["repo", "branch"])?;
                let repo = self.repo(args)?;
                let branch = arg_req(args, "branch")?;
                evidence_text(&evidence::branch_evidence(&repo, &branch)?, &[("/commits", "/commitsTruncated"), ("/files", "/filesTruncated")])
            }
            "worktree_evidence" => {
                only_args(args, &["repo", "path"])?;
                let repo = self.repo(args)?;
                let path = arg_req(args, "path")?;
                let ev = evidence::worktree_evidence(&repo, &path)?;
                let mut v = serde_json::to_value(&ev).map_err(|e| e.to_string())?;
                // The repo is under a configured root, but git may register a worktree of it anywhere. Outside the roots the verdict,
                // the reasons and the counts are still given; the names of the uncommitted files in that folder are not.
                if !self.inside_roots(&ev.path) {
                    withhold_file_names(&mut v);
                }
                evidence_text(
                    &v,
                    &[
                        ("/branchEvidence/commits", "/branchEvidence/commitsTruncated"),
                        ("/branchEvidence/files", "/branchEvidence/filesTruncated"),
                        ("/changes/tracked", "/changes/truncated"),
                        ("/changes/untracked", "/changes/truncated"),
                    ],
                )
            }
            "remove_worktree" => {
                let repo = self.repo(args)?;
                let path = arg_req(args, "path")?;
                let reason = reason(args)?;
                let s = git::snapshot(&repo)?;
                if !s.worktrees.iter().any(|w| same_path(&w.path, &path)) {
                    return Err("that path is not a worktree of this repo".into());
                }
                let _ = writeln!(log, "write: remove_worktree repo={repo:?} path={path:?} reason={reason:?}");
                // The "no process check" acknowledgement is deliberately not reachable from here.
                action(actions::remove_worktree(&repo, &path, false))
            }
            "delete_branch" => {
                let repo = self.repo(args)?;
                let branch = arg_req(args, "name")?;
                let reason = reason(args)?;
                if !git::snapshot(&repo)?.branches.iter().any(|b| b.name == branch) {
                    return Err("no such local branch in this repo".into());
                }
                let _ = writeln!(log, "write: delete_branch repo={repo:?} name={branch:?} reason={reason:?}");
                action(actions::delete_branch(&repo, &branch))
            }
            "prune_worktrees" => {
                let repo = self.repo(args)?;
                let reason = reason(args)?;
                let _ = writeln!(log, "write: prune_worktrees repo={repo:?} reason={reason:?}");
                action(actions::prune_worktrees(&repo))
            }
            _ => Err("unknown tool".into()),
        }
    }

    /// The repo argument must be exactly a repo discovered under a configured root.
    fn repo(&mut self, args: &Value) -> Result<String, String> {
        let want = arg_req(args, "repo")?;
        if self.allowed.is_none() {
            self.allowed = Some(discover_allowed(&self.cfg.roots)?);
        }
        let found = self.allowed.as_ref().into_iter().flatten().find(|r| same_path(&r.path, &want));
        let not_allowed = || "that repo is not under the folders this server was started with; call list_repos".to_string();
        let Some(r) = found else { return Err(not_allowed()) };
        // Checked again on every call: the folder may have been swapped for a link since discovery.
        let still_inside = std::fs::canonicalize(&r.path)
            .map(|c| self.cfg.roots.iter().filter_map(|root| std::fs::canonicalize(root).ok()).any(|root| c.starts_with(root)))
            .unwrap_or(false);
        if !still_inside {
            self.allowed = None;
            return Err(not_allowed());
        }
        Ok(r.path.clone())
    }

    /// Is the folder `path` inside a configured root, links resolved? A folder that cannot be resolved (missing, unreadable) counts as
    /// outside, as does everything when no root can be resolved: what cannot be shown to be inside is treated as outside.
    fn inside_roots(&self, path: &str) -> bool {
        let Ok(c) = std::fs::canonicalize(path) else { return false };
        self.cfg.roots.iter().filter_map(|root| std::fs::canonicalize(root).ok()).any(|root| c.starts_with(root))
    }

    fn root_within_config(&self, root: &str) -> Result<String, String> {
        let outside = || "root is not inside the folders this server was started with".to_string();
        let want = std::fs::canonicalize(root).map_err(|_| outside())?;
        for r in &self.cfg.roots {
            if let Ok(c) = std::fs::canonicalize(r) {
                if want.starts_with(&c) {
                    return Ok(root.to_string());
                }
            }
        }
        Err(outside())
    }
}

const READ_TOOLS: [&str; 6] = ["list_repos", "repo_snapshot", "active_processes", "compare_file", "branch_evidence", "worktree_evidence"];
// No fetch tool on purpose: `git fetch` runs helpers named in a repo's own config (core.sshCommand,
// credential.helper, ...), which a model must not be able to trigger. Fetch stays a CLI command.
const WRITE_TOOLS: [&str; 3] = ["remove_worktree", "delete_branch", "prune_worktrees"];

fn arg_opt(args: &Value, key: &str) -> Result<Option<String>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("`{key}` must be a string")),
    }
}

fn arg_req(args: &Value, key: &str) -> Result<String, String> {
    match arg_opt(args, key)? {
        Some(s) if !s.is_empty() => Ok(s),
        _ => Err(format!("`{key}` is required")),
    }
}

fn reason(args: &Value) -> Result<String, String> {
    let r = arg_req(args, "reason").map_err(|_| "`reason` is required: say why this cleanup is wanted".to_string())?;
    if r.chars().count() > 500 {
        return Err("`reason` must be 500 characters or fewer".into());
    }
    Ok(r)
}

fn action(r: actions::ActionResult) -> Result<(String, bool), String> {
    let is_error = !r.ok;
    let (text, _) = json_text(&r)?;
    Ok((text, is_error))
}

fn json_text<T: serde::Serialize>(v: &T) -> Result<(String, bool), String> {
    Ok((cap(serde_json::to_string_pretty(v).map_err(|e| e.to_string())?), false))
}

fn cap(mut s: String) -> String {
    if s.len() > MAX_RESULT_BYTES {
        let mut cut = MAX_RESULT_BYTES;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push_str("\n... [truncated: result exceeded 200000 bytes]");
    }
    s
}

/// The schemas say `additionalProperties: false`; the evidence tools enforce it, so a misspelt or invented parameter (a "force" or a
/// "reason") is refused instead of silently ignored.
fn only_args(args: &Value, allowed: &[&str]) -> Result<(), String> {
    let obj = args.as_object().ok_or("`arguments` must be an object")?;
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(format!("unexpected argument; this tool takes only: {}", allowed.join(", ")));
    }
    Ok(())
}

/// A JSON object whose keys keep the order given (serde_json sorts `Value` maps unless `preserve_order` is enabled).
struct Ordered<'a>(&'a [(&'a str, Value)]);

impl serde::Serialize for Ordered<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(Some(self.0.len()))?;
        for (k, v) in self.0 {
            m.serialize_entry(k, v)?;
        }
        m.end()
    }
}

/// Longest a reason may be when the evidence has to be withheld (a reason can quote git's error output, which nothing else bounds).
const MAX_REASON_CHARS: usize = 2000;

/// Evidence as `{verdict, reasons, responseTruncated, [truncation], evidence}`, with the verdict and reasons lifted out of the core
/// object so they come first and survive any cut. Past `MAX_RESULT_BYTES`, every list named in `lists` (pairs of JSON pointers into the
/// evidence: the list, and core's own "truncated" flag for it) is cut to the same largest length that fits, its flag is set, and
/// `truncation` says what was removed; the JSON stays valid. The verdict was computed by core over everything, so a cut never changes it.
fn evidence_text<T: serde::Serialize>(ev: &T, lists: &[(&str, &str)]) -> Result<(String, bool), String> {
    let mut full = serde_json::to_value(ev).map_err(|e| e.to_string())?;
    let obj = full.as_object_mut().ok_or("unexpected evidence shape")?;
    let verdict = obj.remove("verdict").ok_or("evidence without a verdict")?;
    let reasons = obj.remove("reasons").unwrap_or_else(|| json!([]));
    let render = |reasons: &Value, evidence: Value, truncation: Option<Value>| -> Result<String, String> {
        let mut fields = vec![("verdict", verdict.clone()), ("reasons", reasons.clone()), ("responseTruncated", json!(truncation.is_some()))];
        if let Some(t) = truncation {
            fields.push(("truncation", t));
        }
        fields.push(("evidence", evidence));
        serde_json::to_string_pretty(&Ordered(&fields)).map_err(|e| e.to_string())
    };
    let s = render(&reasons, full.clone(), None)?;
    if s.len() <= MAX_RESULT_BYTES {
        return Ok((s, false));
    }
    let cut_to = |keep: usize| -> Result<String, String> {
        let mut e = full.clone();
        let mut removed = serde_json::Map::new();
        for (list, flag) in lists {
            if let Some(a) = e.pointer_mut(list).and_then(Value::as_array_mut) {
                if a.len() > keep {
                    removed.insert((*list).to_string(), json!(a.len() - keep));
                    a.truncate(keep);
                    if let Some(f) = e.pointer_mut(flag) {
                        *f = Value::Bool(true);
                    }
                }
            }
        }
        let note = json!({
            "note": format!("the result exceeded {MAX_RESULT_BYTES} bytes, so the lists named here were cut to their first {keep} entries (and their truncated flags set); the verdict and reasons are complete and were computed over everything"),
            "removedEntries": removed,
        });
        render(&reasons, e, Some(note))
    };
    // the largest common length that fits; the full length is known not to
    let longest = lists.iter().filter_map(|(p, _)| full.pointer(p)).filter_map(Value::as_array).map(Vec::len).max().unwrap_or(0);
    if longest > 0 {
        let first = cut_to(0)?;
        if first.len() <= MAX_RESULT_BYTES {
            let (mut lo, mut hi, mut best) = (0, longest - 1, first);
            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                let s = cut_to(mid)?;
                if s.len() <= MAX_RESULT_BYTES {
                    (lo, best) = (mid, s);
                } else {
                    hi = mid - 1;
                }
            }
            return Ok((best, false));
        }
    }
    // still too large with every list empty (very long strings): withhold the evidence, keep the verdict and bounded reasons
    let short: Vec<Value> = reasons
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| match r.as_str() {
            Some(t) if t.chars().count() > MAX_REASON_CHARS => json!(format!("{}... [cut]", t.chars().take(MAX_REASON_CHARS).collect::<String>())),
            _ => r.clone(),
        })
        .collect();
    let note = json!({"note": format!("the result exceeded {MAX_RESULT_BYTES} bytes even with every list cut, so the evidence object is withheld and reasons longer than {MAX_REASON_CHARS} characters are cut")});
    Ok((cap(render(&Value::Array(short), Value::Null, Some(note))?), false))
}

/// Why `withhold_file_names` removed the lists, as told to the caller.
const NAMES_WITHHELD: &str = "this worktree's folder is outside the folders this server was started with, so its uncommitted files are counted (trackedTotal, untrackedTotal), not named; the verdict and reasons were computed over all of them";

/// In serialized worktree evidence, for a worktree outside the roots: remove the lists of uncommitted files (`changes.tracked`,
/// `changes.untracked`; their totals stay), cut git's own message, which can name files in the folder, from a "could not read the changes"
/// reason, and say so in `outsideRoots` (always) and `changes.namesWithheld`. The verdict, the other reasons and counts, and the branch
/// evidence (commits and committed files, which belong to the repository, not to the folder) stay.
fn withhold_file_names(evidence: &mut Value) {
    let Some(obj) = evidence.as_object_mut() else { return };
    obj.insert("outsideRoots".to_string(), json!(true));
    for r in obj.get_mut("reasons").and_then(Value::as_array_mut).into_iter().flatten() {
        if r.as_str().is_some_and(|t| t.starts_with(evidence::CHANGES_UNREADABLE)) {
            *r = json!(format!("{} (git's message is withheld: the folder is outside the folders this server was started with)", evidence::CHANGES_UNREADABLE));
        }
    }
    let Some(changes) = obj.get_mut("changes").and_then(Value::as_object_mut) else { return };
    changes.remove("tracked");
    changes.remove("untracked");
    changes.insert("namesWithheld".to_string(), json!(NAMES_WITHHELD));
}

fn tool_result(text: &str, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

fn repo_prop() -> Value {
    json!({"type": "string", "description": "Absolute path of a repo returned by list_repos"})
}

fn reason_prop() -> Value {
    json!({"type": "string", "maxLength": 500, "description": "Why this cleanup is wanted (recorded in the server log)"})
}

pub fn tool_list(allow_writes: bool) -> Vec<Value> {
    let read = |name: &str, desc: &str, props: Value, req: Vec<&str>| {
        json!({"name": name, "description": desc,
               "inputSchema": {"type": "object", "properties": props, "required": req, "additionalProperties": false},
               "annotations": {"readOnlyHint": true, "openWorldHint": false}})
    };
    let write = |name: &str, desc: &str, props: Value, req: Vec<&str>| {
        json!({"name": name, "description": desc,
               "inputSchema": {"type": "object", "properties": props, "required": req, "additionalProperties": false},
               "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false}})
    };
    let mut t = vec![
        read("list_repos", "List git repos found under the folders this server was started with.",
             json!({"root": {"type": "string", "description": "Optional folder inside the configured roots"}}), vec![]),
        read("repo_snapshot", "Worktrees, branches, health score, and for each a safety status with reasons and a recommended action. Check this before any cleanup.",
             json!({"repo": repo_prop()}), vec!["repo"]),
        read("active_processes", "Live processes (agents, editors, shells) whose working directory is inside the repo's worktrees.",
             json!({"repo": repo_prop()}), vec!["repo"]),
        read("compare_file", "Compare one file (path relative to the worktree root) across every worktree of a repo. Read-only; same-path matching only. Returns each worktree's state (identical, differs, missing, unreadable), whether it is tracked, and a unified diff against the subject for text files that differ. Binary and large files are compared but their content is withheld.",
             json!({"repo": repo_prop(),
                    "path": {"type": "string", "description": "File path relative to the worktree root, e.g. docs/spec.md"},
                    "from": {"type": "string", "description": "Worktree path to compare against (default: the repo's main checkout)"},
                    "source": {"type": "string", "enum": ["workingTree", "committed"], "description": "workingTree (default) includes uncommitted edits; committed compares each worktree's HEAD"}}),
             vec!["repo", "path"]),
        read("branch_evidence", "Read-only evidence for whether the work on one local branch is already on the repo's default branch (compared with origin/<default> when that exists, else the local default). It checks ancestry, patch-equivalent commits (git cherry) and whether each file the branch changed is identical on the default branch today, and lists the unique commits and changed files. The result starts with `verdict` and `reasons`. Verdicts: allOnDefault (a rule named in reasons proved that everything on the branch is on the default branch), partlyOnDefault (some of it is, some is not), uniqueWork (none of the unique work is there), unknown (could not be decided; treat it as keep). Fails closed: any git failure, a missing branch or default branch, or a partial clone gives unknown, and nothing ever guesses toward allOnDefault. Uses local git data only: no network call and no GitHub lookup, so a merge GitHub knows about but git cannot prove is not seen. This is advice, not permission: delete_branch re-checks provability itself and may still refuse, and unknown means keep. An invalid branch name is refused; a branch that does not exist gives unknown.",
             json!({"repo": repo_prop(), "branch": {"type": "string", "description": "Local branch name, e.g. feature/login (not a remote branch)"}}),
             vec!["repo", "branch"]),
        read("worktree_evidence", "Read-only evidence for whether one worktree can be discarded without losing work: its branch (or detached HEAD commit) judged as in branch_evidence, plus its uncommitted work (changed, staged, untracked and conflicted files, an operation in progress) read with git status with filters and fsmonitor off; ignored files are counted, never listed. The result starts with `verdict` and `reasons`. Verdicts: superseded (clean, and every commit is on the default branch), superseded-but-dirty (every commit is on the default branch but uncommitted changes remain, are not compared with it, and would be lost; a dirty worktree is never plain superseded), partly-on-default (clean; some commits are on the default branch, some are not), unique-work (commits or uncommitted changes found nowhere else), unknown (could not be decided; always for the main checkout, a locked, missing or prunable worktree, or when anything fails; treat it as keep). Fails closed and never guesses toward superseded. The path must be a worktree git lists for this repo and must not be a symlink or junction; anything else is refused. For a worktree whose folder is outside the folders this server was started with, outsideRoots is true and the uncommitted files are counted (changes.trackedTotal, changes.untrackedTotal) but not named, nor is git's message when they cannot be read; committed files still are. The verdict is unaffected. Uses local git data only: no network call. This is advice, not permission: remove_worktree re-checks everything itself (live processes included) and may still refuse, and unknown means keep.",
             json!({"repo": repo_prop(), "path": {"type": "string", "description": "Worktree path from repo_snapshot"}}),
             vec!["repo", "path"]),
    ];
    if allow_writes {
        t.push(write("remove_worktree", "Remove one worktree. Refuses anything with uncommitted, unpushed or unmerged work, locks, non-regenerable ignored files (such as .env) or live processes. Cannot be forced.",
                     json!({"repo": repo_prop(), "path": {"type": "string", "description": "Worktree path from repo_snapshot"}, "reason": reason_prop()}),
                     vec!["repo", "path", "reason"]));
        t.push(write("delete_branch", "Delete one local branch, only if its work is provably elsewhere. Returns an undo command. Cannot be forced.",
                     json!({"repo": repo_prop(), "name": {"type": "string"}, "reason": reason_prop()}),
                     vec!["repo", "name", "reason"]));
        t.push(write("prune_worktrees", "Remove git's records of worktree folders that no longer exist. Refuses if a folder may be on an unmounted drive.",
                     json!({"repo": repo_prop(), "reason": reason_prop()}), vec!["repo", "reason"]));
    }
    t
}

#[cfg(test)]
mod tests {
    use super::{evidence_text, resolve_roots, withhold_file_names, MAX_RESULT_BYTES};
    use serde_json::{json, Value};
    use std::ffi::OsString;

    #[test]
    fn evidence_puts_the_verdict_first_and_cuts_lists_to_fit() {
        let (small, _) = evidence_text(&json!({"files": [1, 2], "verdict": "uniqueWork", "reasons": ["r"]}), &[("/files", "/filesTruncated")]).unwrap();
        assert!(small.trim_start().starts_with("{\n  \"verdict\": \"uniqueWork\",\n  \"reasons\""), "{small}");
        let v: Value = serde_json::from_str(&small).unwrap();
        assert_eq!(v["responseTruncated"], false);
        assert!(v["evidence"].get("verdict").is_none() && v["evidence"]["files"].as_array().unwrap().len() == 2);

        let long = "x".repeat(200);
        let big = json!({
            "branchEvidence": {"commits": vec![long.clone(); 3000], "commitsTruncated": false, "files": vec![long.clone(); 10], "filesTruncated": false},
            "changes": {"untracked": vec![long; 3000], "truncated": false},
            "verdict": "unknown", "reasons": ["why"],
        });
        let (s, is_err) = evidence_text(&big, &[("/branchEvidence/commits", "/branchEvidence/commitsTruncated"), ("/branchEvidence/files", "/branchEvidence/filesTruncated"), ("/changes/untracked", "/changes/truncated")]).unwrap();
        assert!(!is_err && s.len() <= MAX_RESULT_BYTES, "{}", s.len());
        assert!(s.trim_start().starts_with("{\n  \"verdict\": \"unknown\""));
        let v: Value = serde_json::from_str(&s).expect("still valid JSON");
        assert_eq!(v["responseTruncated"], true);
        assert_eq!(v["reasons"], json!(["why"]));
        let kept = v["evidence"]["branchEvidence"]["commits"].as_array().unwrap().len();
        assert!(kept > 0 && kept < 3000);
        assert_eq!(v["truncation"]["removedEntries"]["/branchEvidence/commits"], 3000 - kept);
        assert_eq!(v["evidence"]["branchEvidence"]["files"].as_array().unwrap().len(), 10, "short lists are not cut");
        assert_eq!(v["evidence"]["branchEvidence"]["filesTruncated"], false);
        assert_eq!(v["evidence"]["branchEvidence"]["commitsTruncated"], true, "a cut list says so in core's own flag");
        assert_eq!(v["evidence"]["changes"]["truncated"], true);
        // the largest cut that fits, not just any: one more entry per list would not fit
        assert!(kept > 150, "{kept}");

        // strings too long even with every list empty: the evidence is withheld, the verdict is kept
        let huge = json!({"blob": "y".repeat(MAX_RESULT_BYTES * 2), "verdict": "unknown", "reasons": ["z".repeat(MAX_RESULT_BYTES * 2), "short"]});
        let (s, _) = evidence_text(&huge, &[]).unwrap();
        let v: Value = serde_json::from_str(&s).expect("still valid JSON");
        assert_eq!(v["verdict"], "unknown");
        assert!(v["evidence"].is_null());
        assert_eq!(v["reasons"][1], "short");
        assert!(v["reasons"][0].as_str().unwrap().len() < 3000);
    }

    #[test]
    fn flags_beat_env_and_empty_env_falls_back() {
        assert_eq!(resolve_roots(&["/a".into()], Some(OsString::from("/b"))), ["/a"]);
        assert_eq!(resolve_roots(&[], Some(OsString::from("/b"))), ["/b"]);
        assert_eq!(resolve_roots(&[], Some(OsString::from(""))), [crate::default_root()]);
        assert_eq!(resolve_roots(&[], None), [crate::default_root()]);
    }

    #[test]
    fn withholding_removes_the_lists_and_gits_message_and_keeps_everything_else() {
        let unreadable = format!("{}: git status reported a problem: warning: could not open directory 'secret-plan/': Permission denied", worktree_core::evidence::CHANGES_UNREADABLE);
        let mut v = json!({
            "verdict": "unknown", "reasons": ["main checkout", unreadable], "branchEvidence": {"files": [{"path": "committed.txt"}]},
            "changes": {"tracked": [{"path": "a.txt", "status": " M"}], "untracked": ["secret-plan.txt"], "trackedTotal": 2500, "untrackedTotal": 300, "truncated": true, "ignoredCount": 1, "conflicted": 0},
        });
        withhold_file_names(&mut v);
        let text = v.to_string();
        assert!(!text.contains("secret-plan") && !text.contains("a.txt"), "{text}");
        assert_eq!(v["outsideRoots"], true);
        assert_eq!(v["reasons"][0], "main checkout");
        assert!(v["reasons"][1].as_str().unwrap().starts_with(worktree_core::evidence::CHANGES_UNREADABLE), "{text}");
        assert_eq!((&v["changes"]["trackedTotal"], &v["changes"]["untrackedTotal"]), (&json!(2500), &json!(300)), "totals are the real ones, not the cut lists' lengths");
        assert!(v["changes"]["namesWithheld"].is_string() && v["changes"].get("tracked").is_none() && v["changes"].get("untracked").is_none());
        assert_eq!(v["branchEvidence"]["files"][0]["path"], "committed.txt", "committed files are the repository's");
        // nothing to list: still flagged
        let mut v = json!({"verdict": "unknown", "reasons": [], "changes": null});
        withhold_file_names(&mut v);
        assert_eq!(v["outsideRoots"], true);
        assert!(v["changes"].is_null());
    }
}
