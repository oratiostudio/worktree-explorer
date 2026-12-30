//! Command-line front end. It only calls `worktree-core`; it never runs git itself.
//! Exit codes: 0 ok, 1 failure, 2 usage error.

use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;
use worktree_core::actions::{self, ActionResult};
use worktree_core::compare::{self, Comparison, FileState, Source};
use worktree_core::git::{self, Snapshot};
use worktree_core::proc;

pub mod mcp;

const USAGE: &str = "\
worktree-explorer-cli: inspect git repos, worktrees and branches, and clean up safely

USAGE:
  worktree-explorer-cli scan [--root DIR] [--json]
  worktree-explorer-cli snapshot <repo> [--json]
  worktree-explorer-cli processes <repo> [--json]
  worktree-explorer-cli compare <repo> <path> [--from WORKTREE] [--committed] [--diff] [--json]
  worktree-explorer-cli remove-worktree <repo> <worktree-path> [--yes]
  worktree-explorer-cli delete-branch <repo> <branch> [--yes]
  worktree-explorer-cli prune <repo> [--yes]
  worktree-explorer-cli fetch <repo>
  worktree-explorer-cli pull <repo> <worktree-path> [--yes]
  worktree-explorer-cli mcp [--root DIR]... [--allow-writes]
  worktree-explorer-cli --help | --version

`compare` shows how one file (a path relative to the worktree root) differs across every worktree of
the repo. It is read-only. --from picks the worktree to compare against (default: the main checkout),
--committed compares each worktree's HEAD instead of the files on disk, and --diff adds a unified diff
for each worktree that differs. Only same-path files are matched; binary and large files are never
printed, only compared.

`scan` defaults to ~/GitHub. Needs git 2.41 or newer. `processes` needs `lsof` (macOS/Linux).

Changing commands re-check safety when they run and never force anything: they refuse
work that is unpushed, unmerged, dirty, locked, holds non-regenerable ignored files, or is
in use by a live process. They ask you to type `yes` first; without a terminal they refuse
unless you pass --yes. If `lsof` is missing, worktree removal is refused.

`mcp` runs a Model Context Protocol server on stdin/stdout for AI apps. It is read-only unless
--allow-writes is given, and only touches repos found under its --root folders (else the
WORKTREE_EXPLORER_ROOT path list, else ~/GitHub).
";

pub struct Opts {
    json: bool,
    yes: bool,
    roots: Vec<String>,
    allow_writes: bool,
    from: Option<String>,
    committed: bool,
    diff: bool,
    help: bool,
    positional: Vec<String>,
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts { json: false, yes: false, roots: vec![], allow_writes: false, from: None, committed: false, diff: false, help: false, positional: vec![] };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => o.json = true,
            "--yes" | "-y" => o.yes = true,
            "--help" | "-h" => o.help = true,
            "--root" => {
                let v = it.next().ok_or("--root needs a directory")?;
                if v.starts_with('-') {
                    return Err(format!("--root needs a directory, got `{v}`"));
                }
                o.roots.push(v.clone());
            }
            "--allow-writes" => o.allow_writes = true,
            "--committed" => o.committed = true,
            "--diff" => o.diff = true,
            "--from" => {
                let v = it.next().ok_or("--from needs a worktree path")?;
                if v.starts_with('-') {
                    return Err(format!("--from needs a worktree path, got `{v}`"));
                }
                o.from = Some(v.clone());
            }
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ => o.positional.push(a.clone()),
        }
    }
    Ok(o)
}

pub(crate) fn default_root() -> String {
    format!("{}/GitHub", home())
}

fn home() -> String {
    std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default().replace('\\', "/")
}

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(cmd) = args.first() else {
        let _ = write!(err, "{USAGE}");
        return 2;
    };
    match cmd.as_str() {
        "--help" | "-h" | "help" => {
            let _ = write!(out, "{USAGE}");
            return 0;
        }
        "--version" | "-V" => {
            let _ = writeln!(out, "worktree-explorer-cli {}", env!("CARGO_PKG_VERSION"));
            return 0;
        }
        _ => {}
    }
    let opts = match parse(&args[1..]) {
        Ok(o) => o,
        Err(e) => {
            let _ = writeln!(err, "error: {e}\n\n{USAGE}");
            return 2;
        }
    };
    if opts.help {
        let _ = write!(out, "{USAGE}");
        return 0;
    }
    if let Err(e) = check_shape(cmd, &opts) {
        let _ = writeln!(err, "error: {e}\n\n{USAGE}");
        return 2;
    }
    let result = match cmd.as_str() {
        "scan" => scan(&opts, out),
        "snapshot" => one_repo(&opts, err).and_then(|r| snapshot(&r, &opts, out)),
        "processes" => one_repo(&opts, err).and_then(|r| processes(&r, &opts, out)),
        "compare" => compare_cmd(&opts, out),
        "mcp" => mcp::serve_stdio(&opts, err),
        "remove-worktree" => remove_worktree(&opts, out),
        "delete-branch" => delete_branch(&opts, out),
        "prune" => one_repo(&opts, err).and_then(|r| prune(&r, &opts, out)),
        "fetch" => one_repo(&opts, err).and_then(|r| report(actions::fetch(&r), &opts, out)),
        "pull" => pull(&opts, out),
        other => {
            let _ = writeln!(err, "error: unknown command `{other}`\n\n{USAGE}");
            return 2;
        }
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            1
        }
    }
}

/// Reject arguments a command does not take, instead of silently ignoring them
/// (`scan ~/code` would otherwise scan the default folder).
fn check_shape(cmd: &str, o: &Opts) -> Result<(), String> {
    let (positional, takes_root, takes_writes) = match cmd {
        "scan" => (0, true, false),
        "mcp" => (0, true, true),
        "snapshot" | "processes" | "prune" | "fetch" => (1, false, false),
        "remove-worktree" | "delete-branch" | "compare" | "pull" => (2, false, false),
        _ => return Ok(()), // unknown commands are reported by the caller
    };
    if o.positional.len() != positional {
        return Err(format!("`{cmd}` takes {positional} argument(s), got {}", o.positional.len()));
    }
    if !takes_root && !o.roots.is_empty() {
        return Err(format!("`{cmd}` does not take --root"));
    }
    if cmd == "scan" && o.roots.len() > 1 {
        return Err("`scan` takes one --root".into());
    }
    if cmd != "compare" && (o.from.is_some() || o.committed || o.diff) {
        return Err(format!("`{cmd}` does not take --from, --committed or --diff"));
    }
    if !takes_writes && o.allow_writes {
        return Err(format!("`{cmd}` does not take --allow-writes"));
    }
    Ok(())
}

fn one_repo(o: &Opts, _err: &mut dyn Write) -> Result<String, String> {
    match o.positional.as_slice() {
        [r] => Ok(r.clone()),
        _ => Err("expected exactly one <repo> path".into()),
    }
}

fn emit_json<T: serde::Serialize>(out: &mut dyn Write, v: &T) -> Result<(), String> {
    let s = serde_json::to_string_pretty(v).map_err(|e| e.to_string())?;
    writeln!(out, "{s}").map_err(|e| e.to_string())
}

fn scan(o: &Opts, out: &mut dyn Write) -> Result<(), String> {
    let root = o.roots.first().cloned().unwrap_or_else(default_root);
    let repos = git::discover(&root)?;
    if o.json {
        return emit_json(out, &repos);
    }
    for r in &repos {
        let note = if r.via_worktree { "  (found via a worktree)" } else { "" };
        writeln!(out, "{:<28} {}{note}", r.name, r.path).map_err(|e| e.to_string())?;
    }
    writeln!(out, "{} repositories under {root}", repos.len()).map_err(|e| e.to_string())
}

fn snapshot(repo: &str, o: &Opts, out: &mut dyn Write) -> Result<(), String> {
    let s = git::snapshot(repo)?;
    if o.json {
        return emit_json(out, &s);
    }
    text_snapshot(&s, out).map_err(|e| e.to_string())
}

fn text_snapshot(s: &Snapshot, out: &mut dyn Write) -> std::io::Result<()> {
    writeln!(out, "{}  ({})", s.name, s.path)?;
    writeln!(out, "default branch: {}   health: {}/100", s.default_branch, s.health.score)?;
    for i in s.health.items.iter().filter(|i| i.count > 0) {
        writeln!(out, "  - {}: {}", i.label, i.count)?;
    }
    writeln!(out, "\nWORKTREES ({})", s.worktrees.len())?;
    for w in &s.worktrees {
        let branch = w.branch.as_deref().unwrap_or("(detached)");
        writeln!(out, "  {:<13} {:<32} {}", w.status, branch, w.path)?;
        for r in &w.reasons {
            writeln!(out, "                  {r}")?;
        }
    }
    writeln!(out, "\nBRANCHES ({})", s.branches.len())?;
    for b in &s.branches {
        writeln!(out, "  {:<10} {:<8} {:<40} +{}/-{}", b.status, b.action, b.name, b.ahead_main, b.behind_main)?;
    }
    if !s.remote_branches.is_empty() {
        writeln!(out, "\nREMOTE-ONLY BRANCHES: {}", s.remote_branches.len())?;
    }
    Ok(())
}

fn processes(repo: &str, o: &Opts, out: &mut dyn Write) -> Result<(), String> {
    if !proc::available() {
        return Err("process detection needs `lsof`, which is not available here".into());
    }
    let s = git::snapshot(repo)?;
    let paths: Vec<String> = s.worktrees.iter().map(|w| w.path.clone()).collect();
    let procs = proc::active(&paths)?;
    if o.json {
        return emit_json(out, &procs);
    }
    for p in &procs {
        writeln!(out, "{:>7}  {:<7} {:<14} {:<16} {}", p.pid, p.kind, p.label, p.command, p.cwd).map_err(|e| e.to_string())?;
    }
    writeln!(out, "{} live processes in worktrees", procs.len()).map_err(|e| e.to_string())
}

fn compare_cmd(o: &Opts, out: &mut dyn Write) -> Result<(), String> {
    let [repo, path] = o.positional.as_slice() else {
        return Err("expected <repo> and <path>".into());
    };
    let source = if o.committed { Source::Committed } else { Source::WorkingTree };
    let subject = o.from.clone().unwrap_or_else(|| repo.clone());
    let c = compare::file_versions(repo, &subject, path, source)?;
    if o.json {
        return emit_json(out, &c);
    }
    text_compare(&c, o.diff, out).map_err(|e| e.to_string())
}

fn text_compare(c: &Comparison, with_diff: bool, out: &mut dyn Write) -> std::io::Result<()> {
    let src = if c.source == Source::Committed { "committed (HEAD)" } else { "working tree" };
    writeln!(out, "{}   [{src}]   against {}", c.path, c.subject)?;
    let subject_text = c.versions.first().and_then(|v| v.text.as_deref());
    for v in &c.versions {
        let state = match v.state {
            FileState::Subject => "subject",
            FileState::Identical => "identical",
            FileState::Differs => "differs",
            FileState::Missing => "missing",
            FileState::Unreadable => "unreadable",
        };
        let mut note = Vec::new();
        if !matches!(v.tracking, compare::Tracking::Tracked | compare::Tracking::None) {
            note.push(format!("{:?}", v.tracking).to_lowercase());
        }
        if let Some(b) = v.blocked {
            note.push(format!("content withheld: {b:?}").to_lowercase());
        }
        if let Some(r) = &v.reason {
            note.push(r.clone());
        }
        let size = v.size.map(|n| format!("{n} B")).unwrap_or_default();
        writeln!(out, "  {:<10} {:<28} {:>10}  {}", state, v.name, size, note.join("; "))?;
        if with_diff && v.state == FileState::Differs {
            if let (Some(a), Some(b)) = (subject_text, v.text.as_deref()) {
                let d = compare::unified_diff(a, b, &format!("{} (subject)", c.subject), &v.worktree);
                writeln!(out, "{}", d.text.trim_end())?;
            }
        }
    }
    if c.skipped_worktrees > 0 {
        writeln!(out, "{} more worktree(s) were not examined (limit {})", c.skipped_worktrees, compare::MAX_WORKTREES)?;
    }
    Ok(())
}

// ------------------------------------------------------- changing commands ----

/// Ask for a typed `yes`. Without a terminal there is nobody to ask, so refuse.
fn confirm(o: &Opts, _out: &mut dyn Write, what: &str) -> Result<(), String> {
    if o.yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        return Err("not running in a terminal; pass --yes to confirm".into());
    }
    // The prompt goes to stderr so `--json` output on stdout stays parseable.
    let mut prompt = std::io::stderr();
    write!(prompt, "{what}\nType `yes` to continue: ").and_then(|_| prompt.flush()).map_err(|e| e.to_string())?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).map_err(|e| e.to_string())?;
    if line.trim() == "yes" {
        Ok(())
    } else {
        Err("cancelled".into())
    }
}

/// Print the outcome. A refusal is a failure (exit 1) so scripts notice.
fn report(r: ActionResult, o: &Opts, out: &mut dyn Write) -> Result<(), String> {
    if o.json {
        emit_json(out, &r)?;
    } else {
        writeln!(out, "{}", r.message).map_err(|e| e.to_string())?;
        if let Some(u) = &r.undo {
            writeln!(out, "undo: {u}").map_err(|e| e.to_string())?;
        }
    }
    if r.ok {
        Ok(())
    } else if o.json {
        Err("refused".into())
    } else {
        Err("refused (nothing was changed)".into())
    }
}

pub(crate) fn same_path(a: &str, b: &str) -> bool {
    let canon = |p: &str| std::fs::canonicalize(p).map(|c| git::norm_path(&c)).unwrap_or_else(|_| git::norm_path(Path::new(p)));
    canon(a) == canon(b)
}

fn remove_worktree(o: &Opts, out: &mut dyn Write) -> Result<(), String> {
    let [repo, path] = o.positional.as_slice() else {
        return Err("expected <repo> and <worktree-path>".into());
    };
    let s = git::snapshot(repo)?;
    let wt = s.worktrees.iter().find(|w| same_path(&w.path, path)).ok_or("that path is not a worktree of this repo")?;
    let branch = wt.branch.as_deref().unwrap_or("(detached)");
    confirm(o, out, &format!("Remove worktree {} (branch {branch}, status {}).", wt.path, wt.status))?;
    // The no-process-check acknowledgement is deliberately not offered here.
    report(actions::remove_worktree(repo, path, false), o, out)
}

fn delete_branch(o: &Opts, out: &mut dyn Write) -> Result<(), String> {
    let [repo, name] = o.positional.as_slice() else {
        return Err("expected <repo> and <branch>".into());
    };
    let s = git::snapshot(repo)?;
    let b = s.branches.iter().find(|b| &b.name == name).ok_or("no such local branch in this repo")?;
    confirm(o, out, &format!("Delete local branch {} (status {}, +{}/-{} vs {}).", b.name, b.status, b.ahead_main, b.behind_main, s.default_branch))?;
    report(actions::delete_branch(repo, name), o, out)
}

fn pull(o: &Opts, out: &mut dyn Write) -> Result<(), String> {
    let [repo, path] = o.positional.as_slice() else {
        return Err("expected <repo> and <worktree-path>".into());
    };
    let s = git::snapshot(repo)?;
    let wt = s.worktrees.iter().find(|w| same_path(&w.path, path)).ok_or("that path is not a worktree of this repo")?;
    let branch = wt.branch.as_deref().unwrap_or("(detached)");
    confirm(o, out, &format!("Pull {branch} in {} (fetch, then fast-forward only).", wt.path))?;
    report(actions::pull_worktree(repo, path, false), o, out)
}

fn prune(repo: &str, o: &Opts, out: &mut dyn Write) -> Result<(), String> {
    confirm(o, out, &format!("Prune stale worktree records in {repo}."))?;
    report(actions::prune_worktrees(repo), o, out)
}
