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
                let mut all = Vec::new();
                for r in &roots {
                    all.extend(git::discover(r)?);
                }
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
            "remove_worktree" => {
                let repo = self.repo(args)?;
                let path = arg_req(args, "path")?;
                let reason = reason(args)?;
                let s = git::snapshot(&repo)?;
                if !s.worktrees.iter().any(|w| same_path(&w.path, &path)) {
                    return Err("that path is not a worktree of this repo".into());
                }
                let _ = writeln!(log, "write: remove_worktree repo={repo} path={path} reason={reason:?}");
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
                let _ = writeln!(log, "write: delete_branch repo={repo} name={branch} reason={reason:?}");
                action(actions::delete_branch(&repo, &branch))
            }
            "prune_worktrees" => {
                let repo = self.repo(args)?;
                let reason = reason(args)?;
                let _ = writeln!(log, "write: prune_worktrees repo={repo} reason={reason:?}");
                action(actions::prune_worktrees(&repo))
            }
            "fetch_repo" => {
                let repo = self.repo(args)?;
                let reason = reason(args)?;
                let _ = writeln!(log, "write: fetch_repo repo={repo} reason={reason:?}");
                action(actions::fetch(&repo))
            }
            _ => Err("unknown tool".into()),
        }
    }

    /// The repo argument must be exactly a repo discovered under a configured root.
    fn repo(&mut self, args: &Value) -> Result<String, String> {
        let want = arg_req(args, "repo")?;
        if self.allowed.is_none() {
            let mut all = Vec::new();
            for r in &self.cfg.roots {
                all.extend(git::discover(r)?);
            }
            self.allowed = Some(all);
        }
        let found = self.allowed.as_ref().into_iter().flatten().find(|r| same_path(&r.path, &want));
        match found {
            Some(r) => Ok(r.path.clone()),
            None => Err("that repo is not under the folders this server was started with; call list_repos".into()),
        }
    }

    fn root_within_config(&self, root: &str) -> Result<String, String> {
        let want = std::fs::canonicalize(root).map_err(|_| "root does not exist".to_string())?;
        for r in &self.cfg.roots {
            if let Ok(c) = std::fs::canonicalize(r) {
                if want.starts_with(&c) {
                    return Ok(root.to_string());
                }
            }
        }
        Err("root is outside the folders this server was started with".into())
    }
}

const READ_TOOLS: [&str; 3] = ["list_repos", "repo_snapshot", "active_processes"];
const WRITE_TOOLS: [&str; 4] = ["remove_worktree", "delete_branch", "prune_worktrees", "fetch_repo"];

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
    let mut s = serde_json::to_string_pretty(v).map_err(|e| e.to_string())?;
    if s.len() > MAX_RESULT_BYTES {
        let mut cut = MAX_RESULT_BYTES;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push_str("\n... [truncated: result exceeded 200000 bytes]");
    }
    Ok((s, false))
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
    let write = |name: &str, desc: &str, props: Value, req: Vec<&str>, open: bool| {
        json!({"name": name, "description": desc,
               "inputSchema": {"type": "object", "properties": props, "required": req, "additionalProperties": false},
               "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": open}})
    };
    let mut t = vec![
        read("list_repos", "List git repos found under the folders this server was started with.",
             json!({"root": {"type": "string", "description": "Optional folder inside the configured roots"}}), vec![]),
        read("repo_snapshot", "Worktrees, branches, health score, and for each a safety status with reasons and a recommended action. Check this before any cleanup.",
             json!({"repo": repo_prop()}), vec!["repo"]),
        read("active_processes", "Live processes (agents, editors, shells) whose working directory is inside the repo's worktrees.",
             json!({"repo": repo_prop()}), vec!["repo"]),
    ];
    if allow_writes {
        t.push(write("remove_worktree", "Remove one worktree. Refuses anything with uncommitted, unpushed or unmerged work, locks, non-regenerable ignored files (such as .env) or live processes. Cannot be forced.",
                     json!({"repo": repo_prop(), "path": {"type": "string", "description": "Worktree path from repo_snapshot"}, "reason": reason_prop()}),
                     vec!["repo", "path", "reason"], false));
        t.push(write("delete_branch", "Delete one local branch, only if its work is provably elsewhere. Returns an undo command. Cannot be forced.",
                     json!({"repo": repo_prop(), "name": {"type": "string"}, "reason": reason_prop()}),
                     vec!["repo", "name", "reason"], false));
        t.push(write("prune_worktrees", "Remove git's records of worktree folders that no longer exist. Refuses if a folder may be on an unmounted drive.",
                     json!({"repo": repo_prop(), "reason": reason_prop()}), vec!["repo", "reason"], false));
        t.push(write("fetch_repo", "Run `git fetch --all --prune`. The only tool that uses the network.",
                     json!({"repo": repo_prop(), "reason": reason_prop()}), vec!["repo", "reason"], true));
    }
    t
}

#[cfg(test)]
mod tests {
    use super::resolve_roots;
    use std::ffi::OsString;

    #[test]
    fn flags_beat_env_and_empty_env_falls_back() {
        assert_eq!(resolve_roots(&["/a".into()], Some(OsString::from("/b"))), ["/a"]);
        assert_eq!(resolve_roots(&[], Some(OsString::from("/b"))), ["/b"]);
        assert_eq!(resolve_roots(&[], Some(OsString::from(""))), [crate::default_root()]);
        assert_eq!(resolve_roots(&[], None), [crate::default_root()]);
    }
}
