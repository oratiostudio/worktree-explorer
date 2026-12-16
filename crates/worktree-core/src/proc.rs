//! Live process detection: which programs currently have a worktree as their
//! working directory. Uses `lsof` (macOS/Linux) and `ps`; both only see the
//! current user's processes, which is what we want.

use serde::Serialize;
use std::collections::HashMap;
use crate::git::exec;
use std::process::{Command, Stdio};
use std::time::Duration;

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Proc {
    pub pid: u32,
    /// Short program name, e.g. "claude" or "zsh".
    pub command: String,
    pub cwd: String,
    /// "agent" | "editor" | "shell" | "other"
    pub kind: String,
    /// Human-friendly label, e.g. "Claude Code".
    pub label: String,
}

const AGENTS: &[(&str, &str)] = &[
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("copilot", "Copilot CLI"),
    ("gemini", "Gemini CLI"),
    ("aider", "Aider"),
    ("opencode", "OpenCode"),
    ("cursor-agent", "Cursor Agent"),
];
const EDITORS: &[&str] = &[
    "code", "cursor", "zed", "idea", "pycharm", "webstorm", "goland", "clion", "rustrover", "sublime", "xcode", "nvim", "vim", "emacs", "hx",
];
const SHELLS: &[&str] = &["zsh", "bash", "fish", "sh", "nu", "dash", "tcsh"];

fn basename(tok: &str) -> String {
    let b = tok.rsplit('/').next().unwrap_or(tok);
    b.strip_suffix(".js").or_else(|| b.strip_suffix(".mjs")).unwrap_or(b).to_lowercase()
}

fn classify(comm: &str, args: &str) -> (String, String) {
    let comm_l = comm.to_lowercase();
    // Only the program itself, or the script handed to a known interpreter, identifies it:
    // `vim claude.md` must not look like an agent.
    const INTERPRETERS: &[&str] = &["node", "nodejs", "bun", "deno", "python", "python3", "ruby", "bash", "sh", "zsh", "env"];
    let toks: Vec<&str> = args.split_whitespace().collect();
    let mut names: Vec<String> = vec![basename(&comm_l)];
    if let Some(first) = toks.first() {
        let first_b = basename(first);
        names.push(first_b.clone());
        if INTERPRETERS.contains(&first_b.as_str()) {
            if let Some(second) = toks.iter().skip(1).find(|t| !t.starts_with('-')) {
                names.push(basename(second));
            }
        }
    }
    for (key, label) in AGENTS {
        if names.iter().any(|n| n == key) {
            return ("agent".into(), (*label).into());
        }
    }
    let lower_args = args.to_lowercase();
    if lower_args.contains("claude-code") || lower_args.contains("@anthropic-ai/claude") {
        return ("agent".into(), "Claude Code".into());
    }
    if lower_args.contains("@openai/codex") {
        return ("agent".into(), "Codex".into());
    }
    let first = basename(&comm_l);
    if SHELLS.contains(&first.as_str()) || first.starts_with('-') && SHELLS.contains(&first.trim_start_matches('-')) {
        return ("shell".into(), first.trim_start_matches('-').to_string());
    }
    if EDITORS.iter().any(|e| first == *e || first.contains(&format!("{e} helper")) || comm_l.contains("visual studio code")) {
        return ("editor".into(), comm.to_string());
    }
    ("other".into(), comm.to_string())
}

fn under(cwd: &str, path: &str) -> bool {
    let p = path.trim_end_matches('/');
    cwd == p || cwd.starts_with(&format!("{p}/"))
}

/// Is process detection possible on this system (needs `lsof`)?
pub fn available() -> bool {
    let mut cmd = Command::new("lsof");
    crate::git::hide_window(&mut cmd);
    cmd.arg("-v").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

/// Processes whose cwd is inside any of `paths`. Excludes this app itself.
/// Returns `Err` when detection is impossible, so callers that *guard* a destructive
/// action can fail closed instead of mistaking "couldn't look" for "nothing there".
pub fn active(paths: &[String]) -> Result<Vec<Proc>, String> {
    active_impl(paths, false)
}

/// Like `active`, but a non-zero exit from `lsof` (it could not inspect every process, so its list may be partial) is an error too.
/// For destructive actions that cannot tolerate a program being missed.
pub fn active_strict(paths: &[String]) -> Result<Vec<Proc>, String> {
    active_impl(paths, true)
}

fn active_impl(paths: &[String], strict: bool) -> Result<Vec<Proc>, String> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    // lsof reports resolved real paths; compare against both the given and the canonical form.
    let mut roots: Vec<String> = Vec::new();
    for p in paths {
        roots.push(p.clone());
        if let Ok(c) = std::fs::canonicalize(p) {
            roots.push(c.to_string_lossy().into_owned());
        }
    }
    let me = std::process::id();
    let mut cmd = Command::new("lsof");
    cmd.args(["+c", "0", "-d", "cwd", "-Fpcn"]).stdin(Stdio::null());
    let lsof = exec(cmd, Duration::from_secs(15)).map_err(|e| format!("process detection unavailable: {e}"))?;
    // lsof exits non-zero when it can't inspect some processes but still lists the rest; with
    // no output at all (it always sees at least itself) it simply didn't work.
    // A non-zero exit means the list may be incomplete. It is remembered, not returned yet: a process that was already found inside the
    // paths must still be reported as a live process, which no acknowledgement may wave through.
    let partial = strict && !lsof.ok;
    if lsof.stdout.trim().is_empty() {
        return Err("process detection unavailable: lsof produced no output".into());
    }

    // pid -> full command line (needed to see through `node …/claude`)
    let mut args: HashMap<u32, String> = HashMap::new();
    let mut ps_cmd = Command::new("ps");
    ps_cmd.args(["-axo", "pid=,command="]);
    if let Ok(ps) = exec(ps_cmd, Duration::from_secs(10)) {
        for l in ps.stdout.lines() {
            let l = l.trim_start();
            if let Some((pid, rest)) = l.split_once(char::is_whitespace) {
                if let Ok(pid) = pid.parse::<u32>() {
                    args.insert(pid, rest.trim().to_string());
                }
            }
        }
    }

    let mut out: Vec<Proc> = Vec::new();
    let (mut pid, mut comm) = (0u32, String::new());
    for line in lsof.stdout.lines() {
        let Some(tag) = line.get(..1) else { continue };
        let val = &line[1..];
        match tag {
            "p" => pid = val.parse().unwrap_or(0),
            "c" => comm = val.to_string(),
            "n" => {
                if pid == 0 || pid == me || val == "/" {
                    continue;
                }
                if roots.iter().any(|p| under(val, p)) {
                    let a = args.get(&pid).cloned().unwrap_or_default();
                    let (kind, label) = classify(&comm, &a);
                    out.push(Proc { pid, command: comm.clone(), cwd: val.to_string(), kind, label });
                }
            }
            _ => {}
        }
    }
    out.sort_by_key(|p| p.pid);
    out.dedup_by_key(|p| p.pid);
    if partial && out.is_empty() {
        return Err("lsof could not inspect every process, so its list may be incomplete".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_agents_through_node() {
        assert_eq!(classify("node", "node /opt/lib/@anthropic-ai/claude-code/cli.js --resume").0, "agent");
        assert_eq!(classify("claude", "claude").1, "Claude Code");
        assert_eq!(classify("zsh", "-zsh").0, "shell");
        assert_eq!(classify("Code Helper", "x").0, "editor");
        assert_eq!(classify("vite", "node vite").0, "other");
        assert_eq!(classify("vim", "vim claude.md").0, "editor", "an argument must not make vim look like an agent");
        assert_eq!(classify("node", "node /usr/bin/codex --foo").0, "agent");
    }

    #[test]
    fn path_containment_is_exact() {
        assert!(under("/a/b/c", "/a/b"));
        assert!(under("/a/b", "/a/b/"));
        assert!(!under("/a/bc", "/a/b"));
    }
}
