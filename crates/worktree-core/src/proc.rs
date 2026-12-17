//! Live process detection: which programs currently have a worktree as their
//! working directory. Uses `lsof` (macOS/Linux) and `ps`; both only see the
//! current user's processes, which is what we want.

use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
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

/// Where `lsof` and `ps` are looked for first, in order: the system folders of macOS and Linux.
const LSOF_DIRS: &[&str] = &["/usr/sbin/lsof", "/usr/bin/lsof"];
const PS_DIRS: &[&str] = &["/usr/bin/ps", "/bin/ps"];

/// An absolute path for the tool `name`, or None for "not installed". Never a bare name for the OS to search, so a program in the current
/// folder or in a relative PATH entry (`.`, empty) is never run. The system folders in `fixed` come first and must not be inside `near`
/// (the folders being inspected); only then the absolute PATH folders, which must not be inside anything `far` returns (the whole
/// repositories of those folders, worked out only when this fallback is needed, because it asks git). When `far` cannot tell (None),
/// no PATH folder is trusted.
fn resolve_tool(name: &str, fixed: &[&str], path_var: &std::ffi::OsStr, near: &[PathBuf], far: &dyn Fn() -> Option<Vec<PathBuf>>) -> Option<PathBuf> {
    let outside = |p: &Path, roots: &[PathBuf]| !roots.iter().any(|r| crate::git::is_inside(p, r));
    if let Some(p) = fixed.iter().map(PathBuf::from).find(|p| p.is_absolute() && p.is_file() && outside(p, near)) {
        return Some(p);
    }
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let mut candidates = std::env::split_paths(path_var).filter(|d| d.is_absolute()).map(|d| d.join(&file)).filter(|p| p.is_file()).peekable();
    candidates.peek()?;
    let far = far()?;
    candidates.find(|p| outside(p, near) && outside(p, &far))
}

/// The whole repositories of `paths`, which a PATH folder must be outside of. For a destructive action's guard, a folder whose repository
/// `roots_of` cannot describe makes every PATH folder untrusted (None); for display, that folder only falls back to excluding itself.
fn far_roots(paths: &[String], mode: Mode, roots_of: &dyn Fn(&str) -> Option<Vec<PathBuf>>) -> Option<Vec<PathBuf>> {
    let each = paths.iter().map(|p| roots_of(p));
    match mode {
        Mode::Display => Some(each.flatten().flatten().collect()),
        Mode::Guard | Mode::Strict => each.collect::<Option<Vec<_>>>().map(|v| v.concat()),
    }
}

fn path_var() -> std::ffi::OsString {
    std::env::var_os("PATH").unwrap_or_default()
}

/// Is process detection possible on this system (needs `lsof`)? Only looks for it; nothing is run. Advisory only: it knows no
/// repository, so it cannot apply the exclusions the `active*` functions apply, and an `lsof` found only inside an inspected repository
/// counts here while those refuse it. The guards rely on `active_guard` and `active_strict`, never on this.
pub fn available() -> bool {
    resolve_tool("lsof", LSOF_DIRS, &path_var(), &[], &|| Some(Vec::new())).is_some()
}

/// Processes whose cwd is inside any of `paths`. Excludes this app itself.
/// Returns `Err` when detection is impossible, so callers that *guard* a destructive
/// action can fail closed instead of mistaking "couldn't look" for "nothing there".
/// For display: when git cannot describe an inspected folder's repository, PATH folders outside that folder are still used to find
/// `lsof` and `ps`. A guard before a destructive action uses `active_guard` or `active_strict` instead.
pub fn active(paths: &[String]) -> Result<Vec<Proc>, String> {
    active_impl(paths, Mode::Display, &path_var())
}

/// Like `active`, for the guard of a destructive action: when git cannot describe an inspected folder's repository, no PATH folder is
/// trusted (system folders still are), so detection is unavailable rather than run with a tool that may live in that repository.
pub(crate) fn active_guard(paths: &[String]) -> Result<Vec<Proc>, String> {
    active_impl(paths, Mode::Guard, &path_var())
}

/// Like `active_guard`, but a non-zero exit from `lsof` (it could not inspect every process, so its list may be partial) is an error too.
/// For destructive actions that cannot tolerate a program being missed.
pub fn active_strict(paths: &[String]) -> Result<Vec<Proc>, String> {
    active_impl(paths, Mode::Strict, &path_var())
}

/// How much `active_impl` may assume. `Display` trusts PATH folders outside an inspected folder whose repository git cannot describe;
/// `Guard` and `Strict` trust none then; `Strict` also treats a partial `lsof` list as an error.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Display,
    Guard,
    Strict,
}

/// `path_var` is the PATH that `lsof` and `ps` are looked for in (after the system folders).
fn active_impl(paths: &[String], mode: Mode, path_var: &std::ffi::OsStr) -> Result<Vec<Proc>, String> {
    let strict = mode == Mode::Strict;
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
    // a tool found on PATH must not come from anywhere in the repositories being inspected: the main checkout, the git folder or a
    // sibling worktree included
    let near: Vec<PathBuf> = roots.iter().map(PathBuf::from).collect();
    // asked once, and only if PATH has to be searched
    let far_cache: std::cell::OnceCell<Option<Vec<PathBuf>>> = std::cell::OnceCell::new();
    let far = || far_cache.get_or_init(|| far_roots(paths, mode, &|p| crate::git::repo_roots(p).ok())).clone();
    let lsof = resolve_tool("lsof", LSOF_DIRS, path_var, &near, &far)
        .ok_or("process detection unavailable: lsof was not found in a system folder or a trusted PATH folder")?;
    let mut cmd = Command::new(lsof);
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
    let ps_out = resolve_tool("ps", PS_DIRS, path_var, &near, &far).map(|ps| {
        let mut ps_cmd = Command::new(ps);
        ps_cmd.args(["-axo", "pid=,command="]);
        exec(ps_cmd, Duration::from_secs(10))
    });
    if let Some(Ok(ps)) = ps_out {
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
    fn tools_resolve_to_absolute_paths_outside_the_inspected_repositories() {
        let root = std::env::temp_dir().join(format!("wc-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let file = format!("lsof{}", std::env::consts::EXE_SUFFIX);
        let plant = |dir: &Path| {
            std::fs::create_dir_all(dir).unwrap();
            let f = dir.join(&file);
            std::fs::write(&f, b"").unwrap();
            f
        };
        let (wt, main, sys, user) = (root.join("wt"), root.join("main"), root.join("sys"), root.join("user"));
        let planted = plant(&wt.join("bin"));
        plant(&main.join("bin"));
        let system = plant(&sys);
        let good = plant(&user);
        let near = vec![wt.clone()];
        let far = || Some(vec![wt.clone(), main.clone()]); // the worktree's repository: its main checkout too
        let nothing = || Some(Vec::new());
        let unknown = || None;
        let fixed_s = system.to_string_lossy().into_owned();
        let path = |dirs: &[&Path]| std::env::join_paths(dirs).unwrap();

        // a system folder wins over anything on PATH
        assert_eq!(resolve_tool("lsof", &[&fixed_s], &path(&[&user]), &near, &far), Some(system.clone()));
        // a PATH folder in the inspected worktree or elsewhere in its repository is passed over, a relative one is never used
        let found = resolve_tool("lsof", &["/nonexistent/lsof"], &path(&[&wt.join("bin"), &main.join("bin"), Path::new("."), Path::new("bin"), &user]), &near, &far);
        assert_eq!(found, Some(good.clone()));
        assert!(found.unwrap().is_absolute());
        // nothing outside: "not installed", never the planted one
        assert_eq!(resolve_tool("lsof", &[], &path(&[&wt.join("bin"), &main.join("bin")]), &near, &far), None);
        assert_eq!(resolve_tool("lsof", &[planted.to_str().unwrap()], &path(&[]), &near, &nothing), None, "a fixed path inside the worktree is refused too");
        assert_eq!(resolve_tool("lsof", &[], &path(&[]), &near, &far), None);
        // when the repositories cannot be described, no PATH folder is trusted (a system folder still is)
        assert_eq!(resolve_tool("lsof", &[], &path(&[&user]), &near, &unknown), None);
        assert_eq!(resolve_tool("lsof", &[&fixed_s], &path(&[&user]), &near, &unknown), Some(system.clone()));
        // the repository is only asked about when PATH has to be searched
        let asked = std::cell::Cell::new(false);
        let spy = || {
            asked.set(true);
            Some(Vec::new())
        };
        resolve_tool("lsof", &[&fixed_s], &path(&[&user]), &near, &spy);
        assert!(!asked.get());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_display_trusts_path_when_a_repository_cannot_be_described() {
        let paths = vec!["/known".to_string(), "/broken".to_string()];
        let roots_of = |p: &str| (p == "/known").then(|| vec![PathBuf::from("/known"), PathBuf::from("/known-main")]);
        assert_eq!(far_roots(&paths, Mode::Display, &roots_of), Some(vec![PathBuf::from("/known"), PathBuf::from("/known-main")]));
        // the guard of a destructive action, strict or not, trusts no PATH folder then
        assert_eq!(far_roots(&paths, Mode::Guard, &roots_of), None);
        assert_eq!(far_roots(&paths, Mode::Strict, &roots_of), None);
        let known = vec!["/known".to_string()];
        assert!(far_roots(&known, Mode::Guard, &roots_of).is_some());
    }

    /// Unix only (CI): `lsof` and `ps` planted in the inspected repository, reachable through PATH (absolute and relative entries), are
    /// real programs that leave a marker when run; process detection must never start them.
    #[cfg(unix)]
    #[test]
    fn a_planted_lsof_or_ps_in_the_inspected_repository_never_runs() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("wc-tools-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        std::fs::create_dir_all(repo.join("bin")).unwrap();
        let o = Command::new("git").arg("-C").arg(&repo).args(["init", "-q"]).output().unwrap();
        assert!(o.status.success());
        let marker = root.join("ran.txt");
        for tool in ["lsof", "ps"] {
            for dir in [repo.join("bin"), repo.clone()] {
                let f = dir.join(tool);
                std::fs::write(&f, format!("#!/bin/sh\necho {tool} >> '{}'\n", marker.display())).unwrap();
                std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let path = std::env::join_paths([repo.join("bin"), PathBuf::from("."), PathBuf::from("bin")]).unwrap();
        let paths = vec![repo.to_string_lossy().into_owned()];
        // with a system lsof this may answer, without one it cannot check; either way the planted tools never ran
        let res = active_impl(&paths, Mode::Strict, &path);
        let _ = active_impl(&paths, Mode::Guard, &path);
        let _ = active_impl(&paths, Mode::Display, &path);
        assert!(!marker.exists(), "a planted tool ran: {}; result {res:?}", std::fs::read_to_string(&marker).unwrap_or_default());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn path_containment_is_exact() {
        assert!(under("/a/b/c", "/a/b"));
        assert!(under("/a/b", "/a/b/"));
        assert!(!under("/a/bc", "/a/b"));
    }
}
