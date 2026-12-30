//! Settings → "Register with …": runs `claude mcp add`, `codex mcp add` or `grok mcp add` so the chosen agent can use the worktree-explorer
//! MCP server.
//!
//! The only change this makes outside the app is that one entry in the agent's own user config, made by the agent's own command, and only when
//! the user clicks Register. It never touches a repository. Nothing goes through a shell: the agent is started directly with every value
//! as its own argument, so no quoting is needed to run it; the command shown to the user is quoted for reading and copying only.
//!
//! The CLI is the one that ships inside the app unless the caller names another (`cli` empty means the bundled one). The bundled file is the
//! app's own, so it is exempt from the planted-program rule below, and it is run once (`--version`) before it is registered.
//!
//! Inputs are checked first: a CLI the caller names must be an existing file named exactly `worktree-explorer-cli` (`.exe` on Windows) at an absolute
//! path outside the scan folder and the repositories the app shows, the scan root an existing absolute folder, and neither may hold a control character. The agent's
//! program is not run from inside them either. The write tools (`--allow-writes`) are added only when asked for.
//! Whether the server is registered is read from Claude's config file without starting anything; Codex and Grok Build are asked with
//! `mcp list --json`, under the same planted-program rule.

use crate::agent::{self, Kind};
use crate::bundled_cli::{self, CLI_FILE};
use serde::Serialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const NAME: &str = "worktree-explorer";
const LIMIT: Duration = Duration::from_secs(20);
const MAX_MESSAGE: usize = 300;

/// What Claude Code's config says about the server. `registered` is for the user scope, which is where Register puts it.
#[derive(Serialize, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub claude_found: bool,
    pub registered: bool,
    pub command: Option<String>,
    pub root: Option<String>,
    pub allow_writes: bool,
}

/// Claude's user config: `$CLAUDE_CONFIG_DIR/.claude.json` when that is an absolute folder, else `~/.claude.json`.
fn config_file() -> Option<PathBuf> {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).filter(|p| p.is_absolute());
    dir.or_else(|| crate::claude::homes().into_iter().next()).map(|d| d.join(".claude.json"))
}

/// The server's entry in a config file's top-level `mcpServers`.
fn parse_status(json: &str) -> Status {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Status::default() };
    let Some(entry) = v.get("mcpServers").and_then(|m| m.get(NAME)) else { return Status::default() };
    let args: Vec<&str> = entry.get("args").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
    Status {
        claude_found: false,
        registered: true,
        command: entry.get("command").and_then(|c| c.as_str()).map(String::from),
        root: args.iter().position(|a| *a == "--root").and_then(|i| args.get(i + 1)).map(|s| s.to_string()),
        allow_writes: args.contains(&"--allow-writes"),
    }
}

/// The server's entry in what `codex mcp list --json` prints.
fn parse_codex_status(json: &str) -> Status {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Status::default() };
    let Some(t) = v.as_array().and_then(|a| a.iter().find(|e| e.get("name").and_then(|n| n.as_str()) == Some(NAME))).and_then(|e| e.get("transport")) else { return Status::default() };
    // the same fields as Claude's entry
    parse_status(&serde_json::json!({ "mcpServers": { NAME: t } }).to_string())
}

/// The server's entry in what `grok mcp list --json` prints.
fn parse_grok_status(json: &str) -> Status {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Status::default() };
    let Some(e) = v.as_array().and_then(|a| a.iter().find(|e| e.get("name").and_then(|n| n.as_str()) == Some(NAME))) else { return Status::default() };
    parse_status(&serde_json::json!({ "mcpServers": { NAME: e } }).to_string())
}

/// `root` is the scan folder (empty when none is chosen yet) and `repos` the repositories shown: a program inside one of them is not started.
pub fn status(kind: Kind, root: &str, repos: &[PathBuf]) -> Status {
    status_with(kind, agent::find(kind), root, repos)
}

fn status_with(kind: Kind, program: Option<PathBuf>, root: &str, repos: &[PathBuf]) -> Status {
    let listed = || {
        let p = program.as_ref()?;
        // every path starts with the empty one, so no scan folder must not count as one
        let planted = (!root.is_empty() && inside(p, Path::new(root))) || repos.iter().any(|r| inside(p, r));
        if planted { None } else { run(p, &["mcp", "list", "--json"].map(OsString::from)).ok() }
    };
    let mut s = match kind {
        Kind::Claude => config_file().and_then(|f| std::fs::read_to_string(f).ok()).map(|t| parse_status(&t)),
        Kind::Codex => listed().map(|t| parse_codex_status(&t)),
        Kind::Grok => listed().map(|t| parse_grok_status(&t)),
    }
    .unwrap_or_default();
    s.claude_found = program.is_some();
    s
}

/// The CLI file and scan folder, checked. An empty `cli` means the bundled tool.
fn validate(cli: &str, root: &str, repos: &[PathBuf]) -> Result<(PathBuf, PathBuf), String> {
    validate_with(cli, root, repos, bundled_cli::path())
}

fn validate_with(cli: &str, root: &str, repos: &[PathBuf], bundled: Option<PathBuf>) -> Result<(PathBuf, PathBuf), String> {
    if cli.chars().chain(root.chars()).any(char::is_control) {
        return Err("a path cannot contain a control character or a line break".into());
    }
    let use_bundled = cli.is_empty();
    let cli = if use_bundled {
        bundled.ok_or_else(|| format!("The command-line tool that ships with the app ({CLI_FILE}) is not beside it; reinstall the app or pick one under Advanced"))?
    } else {
        PathBuf::from(cli)
    };
    let root = PathBuf::from(root);
    if !cli.is_absolute() || !root.is_absolute() {
        return Err("both paths must be absolute".into());
    }
    if cli.file_name().and_then(|s| s.to_str()) != Some(CLI_FILE) || !cli.is_file() {
        return Err(format!("{} is not a {CLI_FILE} program", cli.display()));
    }
    if !root.is_dir() {
        return Err(format!("{} is not a folder", root.display()));
    }
    // a program inside the scanned folders could have been planted by a repository that was cloned there; the app's own copy is not
    if !use_bundled && could_be_planted(&cli, &root, repos) {
        return Err(format!("{} is inside the folder to scan or a repository shown in the app, where a clone could have put it; keep the program outside them", cli.display()));
    }
    Ok((cli, root))
}

/// Whether `path` is within `folder`, after resolving links and `..`.
fn inside(path: &Path, folder: &Path) -> bool {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    real(path).starts_with(real(folder))
}

/// A program that a cloned repository could have planted: inside the scan folder or inside a repository the app knows (`repos`, which
/// includes the ones added by hand). Not every `.git` on disk counts: Homebrew's own folder is a git repository, and `claude` lives in it.
fn could_be_planted(program: &Path, root: &Path, repos: &[PathBuf]) -> bool {
    inside(program, root) || repos.iter().any(|r| inside(program, r))
}

fn add_args(cli: &Path, root: &Path, allow_writes: bool) -> Vec<OsString> {
    let mut a: Vec<OsString> = ["mcp", "add", "--scope", "user", NAME, "--"].map(OsString::from).into();
    a.extend([cli.as_os_str().to_owned(), "mcp".into(), "--root".into(), root.as_os_str().to_owned()]);
    if allow_writes {
        a.push("--allow-writes".into());
    }
    a
}

fn remove_args() -> Vec<OsString> {
    ["mcp", "remove", "--scope", "user", NAME].map(OsString::from).into()
}

/// `args` without Claude's `--scope user`, which Codex does not have: its servers are always the user's.
fn for_kind(kind: Kind, mut args: Vec<OsString>) -> Vec<OsString> {
    if kind == Kind::Codex {
        if let Some(i) = args.iter().position(|a| a == "--scope") {
            args.drain(i..i + 2);
        }
    }
    args
}

/// `args` as a command line for reading, in POSIX shell quoting (a word is left bare only when it holds nothing a shell treats specially).
/// It is not what runs, and on Windows it is not for pasting into cmd.exe or PowerShell.
fn display_as(kind: Kind, args: &[OsString]) -> String {
    let word = |s: &str| {
        if !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || "/._-:~+=".contains(c)) { s.to_string() } else { format!("'{}'", s.replace('\'', "'\\''")) }
    };
    std::iter::once(kind.program().to_string()).chain(args.iter().map(|a| word(&a.to_string_lossy()))).collect::<Vec<_>>().join(" ")
}

pub fn preview(kind: Kind, cli: &str, root: &str, allow_writes: bool, repos: &[PathBuf]) -> Result<String, String> {
    let (cli, root) = validate(cli, root, repos)?;
    Ok(display_as(kind, &for_kind(kind, add_args(&cli, &root, allow_writes))))
}

/// Run `claude` with `args`, with no input, in the home folder (not wherever the app was started), for at most `LIMIT`.
fn run(claude: &Path, args: &[OsString]) -> Result<String, String> {
    let cwd = crate::claude::homes().into_iter().next().unwrap_or_else(std::env::temp_dir);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let extra = claude.parent().map(Path::to_path_buf).into_iter().chain(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from)).filter(|d| d.is_absolute());
    let mut cmd = Command::new(claude);
    if let Ok(joined) = std::env::join_paths(std::env::split_paths(&path).chain(extra)) {
        cmd.env("PATH", joined);
    }
    let mut child = cmd
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start {}: {e}", claude.display()))?;
    // read both pipes while the child runs, so a chatty child cannot fill a pipe and block until the time limit
    fn drain(pipe: Option<impl std::io::Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    }
    let (out_t, err_t) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let start = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s,
            None if start.elapsed() > LIMIT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("the agent did not finish in time".into());
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    if status.success() {
        return Ok(String::from_utf8_lossy(&out_t.join().unwrap_or_default()).into_owned());
    }
    let (out, err) = (out_t.join().unwrap_or_default(), err_t.join().unwrap_or_default());
    let text = String::from_utf8_lossy(&[err, out].concat()).trim().chars().take(MAX_MESSAGE).collect::<String>();
    Err(format!("the mcp command failed ({status}){}", if text.is_empty() { String::new() } else { format!(": {text}") }))
}

#[allow(clippy::too_many_arguments)]
fn register_via(kind: Kind, claude: &Path, cli: &str, root: &str, allow_writes: bool, replace: bool, registered: bool, repos: &[PathBuf]) -> Result<String, String> {
    let (cli_path, root) = validate(cli, root, repos)?;
    if cli.is_empty() {
        bundled_cli::verify(&cli_path)?;
    }
    let cli = cli_path;
    if could_be_planted(claude, &root, repos) {
        return Err(format!("{} is inside the folder to scan or a repository shown in the app, so it was not run", claude.display()));
    }
    if registered && !replace {
        return Err(format!("{NAME} is already registered; choose Replace to register it again"));
    }
    if registered {
        run(claude, &for_kind(kind, remove_args()))?;
    }
    let args = for_kind(kind, add_args(&cli, &root, allow_writes));
    run(claude, &args).map_err(|e| if registered { format!("{e}. The previous {NAME} registration was removed first, so it is not registered now; fix the problem and register again") } else { e })?;
    Ok(display_as(kind, &args))
}

/// Register the server. When it is already registered, only with `replace`, which removes the old entry first. Returns the command run.
pub fn register(kind: Kind, cli: &str, root: &str, allow_writes: bool, replace: bool, repos: &[PathBuf]) -> Result<String, String> {
    let program = agent::find(kind).ok_or_else(|| format!("{} ({}) was not found on this computer", kind.title(), kind.program()))?;
    register_via(kind, &program, cli, root, allow_writes, replace, status(kind, root, repos).registered, repos)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("we-mcp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::canonicalize(&d).unwrap()
    }

    fn fake_cli(dir: &Path) -> PathBuf {
        let p = dir.join(if cfg!(windows) { "worktree-explorer-cli.exe" } else { "worktree-explorer-cli" });
        std::fs::write(&p, "").unwrap();
        p
    }

    #[cfg(unix)]
    #[test]
    fn a_program_inside_a_repository_is_not_started_to_read_the_status() {
        let d = std::env::temp_dir().join(format!("we-mcp-planted-status-{}", std::process::id()));
        let repo = d.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let (program, out) = fake_claude(&repo, false);
        for kind in [Kind::Codex, Kind::Grok] {
            status_with(kind, Some(program.clone()), "", std::slice::from_ref(&repo));
            status_with(kind, Some(program.clone()), &d.to_string_lossy(), &[]);
            assert!(!out.exists(), "{kind:?}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn codex_is_registered_without_a_scope_and_read_back() {
        let add = for_kind(Kind::Codex, add_args(Path::new("/x/cli"), Path::new("/r"), true));
        assert_eq!(display_as(Kind::Codex, &add), "codex mcp add worktree-explorer -- /x/cli mcp --root /r --allow-writes");
        let s = parse_codex_status(r#"[{"name":"worktree-explorer","transport":{"type":"stdio","command":"/x/cli","args":["mcp","--root","/r"]}}]"#);
        assert!(s.registered && !s.allow_writes && s.root.as_deref() == Some("/r") && s.command.as_deref() == Some("/x/cli"));
        assert!(!parse_codex_status("[]").registered);
        let g = parse_grok_status(r#"[{"name":"worktree-explorer","command":"/x/cli","args":["mcp","--root","/r","--allow-writes"],"scope":"user"}]"#);
        assert!(g.registered && g.allow_writes && g.root.as_deref() == Some("/r"));
        assert!(!parse_grok_status("[]").registered);
    }

    #[test]
    fn status_reads_the_servers_entry_only() {
        let json = r#"{"mcpServers":{"other":{"command":"x"},"worktree-explorer":{"command":"/b/worktree-explorer-cli","args":["mcp","--root","/code","--allow-writes"]}}}"#;
        let s = parse_status(json);
        assert!(s.registered && s.allow_writes);
        assert_eq!((s.command.as_deref(), s.root.as_deref()), (Some("/b/worktree-explorer-cli"), Some("/code")));
        let ro = parse_status(r#"{"mcpServers":{"worktree-explorer":{"command":"c","args":["mcp","--root","/r"]}}}"#);
        assert!(ro.registered && !ro.allow_writes);
        for none in ["", "not json", "{}", r#"{"mcpServers":{"other":{}}}"#] {
            assert_eq!(parse_status(none), Status::default(), "{none:?}");
        }
    }

    #[test]
    fn inputs_are_checked_before_anything_runs() {
        let d = tmp("validate");
        let cli = fake_cli(&d);
        let root = d.join("code");
        std::fs::create_dir_all(&root).unwrap();
        let (c, r) = (cli.to_string_lossy().to_string(), root.to_string_lossy().to_string());
        assert!(validate(&c, &r, &[]).is_ok());
        assert!(validate("worktree-explorer-cli", &r, &[]).is_err(), "relative CLI path");
        assert!(validate(&c, "code", &[]).is_err(), "relative root");
        assert!(validate(&c, &format!("{r}\nmcp"), &[]).is_err(), "line break");
        assert!(validate(&format!("{c}\0"), &r, &[]).is_err(), "NUL");
        assert!(validate(&d.join("missing").to_string_lossy(), &r, &[]).is_err(), "missing file");
        let other = d.join("some-other-tool");
        std::fs::write(&other, "").unwrap();
        assert!(validate(&other.to_string_lossy(), &r, &[]).is_err(), "only the worktree-explorer CLI is registered");
        assert!(validate(&c, &c, &[]).is_err(), "root must be a folder");
        // only the exact file name, not another extension of it
        for name in ["worktree-explorer-cli.sh", "worktree-explorer-cli.py", "worktree-explorer-cli.bak", "worktree-explorer-cli2"] {
            let f = d.join(name);
            std::fs::write(&f, "").unwrap();
            assert!(validate(&f.to_string_lossy(), &r, &[]).is_err(), "{name}");
        }
        // a program inside the scan folder (where a cloned repository could plant one) is refused, also through `..` and a link
        let planted = fake_cli(&{ let p = root.join("repo"); std::fs::create_dir_all(&p).unwrap(); p });
        assert!(validate(&planted.to_string_lossy(), &r, &[]).is_err(), "inside the scan folder");
        assert!(validate(&root.join("repo/../repo").join(CLI_FILE).to_string_lossy(), &r, &[]).is_err(), "through ..");
        #[cfg(unix)]
        {
            let link = d.join("link");
            std::os::unix::fs::symlink(root.join("repo"), &link).unwrap();
            assert!(validate(&link.join(CLI_FILE).to_string_lossy(), &r, &[]).is_err(), "through a link");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_command_is_user_scope_read_only_unless_asked_and_quoted_for_reading() {
        let d = tmp("cmd");
        let cli = fake_cli(&d);
        let root = d.join("my code's");
        std::fs::create_dir_all(&root).unwrap();
        let (c, r) = (cli.to_string_lossy().to_string(), root.to_string_lossy().to_string());
        let ro = preview(Kind::Claude, &c, &r, false, &[]).unwrap();
        assert!(ro.starts_with("claude mcp add --scope user worktree-explorer -- ") && !ro.contains("--allow-writes"), "{ro}");
        assert!(ro.contains("my code'\\''s'"), "{ro}");
        assert!(preview(Kind::Claude, &c, &r, true, &[]).unwrap().ends_with(" --allow-writes"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_program_inside_a_known_repository_is_refused_but_a_homebrew_style_git_folder_is_not() {
        let d = tmp("known");
        let (root, repo) = (d.join("code"), d.join("elsewhere/repo"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("tools")).unwrap();
        let (r, known) = (root.to_string_lossy().to_string(), vec![repo.clone()]);
        let planted = fake_cli(&repo.join("tools"));
        assert!(validate(&planted.to_string_lossy(), &r, &known).is_err(), "inside a repository the app knows, outside the scan folder");
        assert!(validate(&repo.join("tools/../tools").join(CLI_FILE).to_string_lossy(), &r, &known).is_err(), "through ..");
        #[cfg(unix)]
        {
            let link = d.join("link");
            std::os::unix::fs::symlink(repo.join("tools"), &link).unwrap();
            assert!(validate(&link.join(CLI_FILE).to_string_lossy(), &r, &known).is_err(), "through a link");
        }
        // a git folder the app does not know (Homebrew's /opt/homebrew is one) does not block its programs
        let brew = d.join("opt/homebrew");
        std::fs::create_dir_all(brew.join(".git")).unwrap();
        std::fs::create_dir_all(brew.join("Caskroom/claude-code/1.0")).unwrap();
        let in_brew = fake_cli(&brew.join("Caskroom/claude-code/1.0"));
        assert!(validate(&in_brew.to_string_lossy(), &r, &known).is_ok(), "a CLI under a Homebrew-style prefix");
        assert!(!could_be_planted(&brew.join("Caskroom/claude-code/1.0/claude"), &root, &known), "claude under it");
        assert!(could_be_planted(&repo.join("tools/claude"), &root, &known), "claude in a known repository");
        assert!(could_be_planted(&root.join("x/claude"), &root, &known), "claude in the scan folder");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_empty_cli_means_the_bundled_tool_which_is_exempt_from_the_planted_rule_but_not_from_the_name_rule() {
        let d = tmp("bundled");
        let root = d.join("code");
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let r = root.to_string_lossy().to_string();
        let ship = fake_cli(&repo); // inside the scan folder, as a dev build's sidecar is
        let ok = validate_with("", &r, &[], Some(ship.clone())).unwrap();
        assert_eq!(ok.0, ship);
        assert!(validate_with(&ship.to_string_lossy(), &r, &[], Some(ship.clone())).is_err(), "the same file named by hand is still refused there");
        let e = validate_with("", &r, &[], None).unwrap_err();
        assert!(e.contains("ships with the app") && e.contains("not beside"), "{e}");
        let wrong = d.join("other-tool");
        std::fs::write(&wrong, "").unwrap();
        assert!(validate_with("", &r, &[], Some(wrong)).unwrap_err().contains("is not a"), "the bundled file must have the tool's exact name");
        assert!(validate_with("", "code", &[], Some(ship)).is_err(), "the scan folder is still checked");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A stand-in `claude` that records each argument on a line of its own; run by a real process, nothing in a value is executed.
    #[cfg(unix)]
    fn fake_claude(dir: &Path, fail: bool) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let (bin, out) = (dir.join("claude"), dir.join("calls"));
        let body = format!("#!/bin/sh\necho \"--call\" >> \"{}\"\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> \"{}\"; done\n{}", out.display(), out.display(), if fail { "echo boom >&2; exit 3\n" } else { "" });
        std::fs::write(&bin, body).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        (bin, out)
    }

    #[cfg(unix)]
    #[test]
    fn a_real_process_gets_each_value_as_one_argument_and_nothing_is_executed() {
        let d = tmp("run");
        let cli = fake_cli(&d);
        let root = d.join("re'po $(touch pwned) x");
        std::fs::create_dir_all(&root).unwrap();
        let (claude, out) = fake_claude(&d, false);
        let (c, r) = (cli.to_string_lossy().to_string(), root.to_string_lossy().to_string());
        register_via(Kind::Claude, &claude, &c, &r, true, false, false, &[]).unwrap();
        let lines: Vec<String> = std::fs::read_to_string(&out).unwrap().lines().map(String::from).collect();
        assert_eq!(lines, ["--call", "mcp", "add", "--scope", "user", NAME, "--", &c, "mcp", "--root", &r, "--allow-writes"]);
        assert!(!d.join("pwned").exists() && !root.join("pwned").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_entry_is_replaced_only_when_asked_and_removed_first() {
        let d = tmp("replace");
        let cli = fake_cli(&d);
        let (claude, out) = fake_claude(&d, false);
        let root = d.join("code");
        std::fs::create_dir_all(&root).unwrap();
        let (c, r) = (cli.to_string_lossy().to_string(), root.to_string_lossy().to_string());
        assert!(register_via(Kind::Claude, &claude, &c, &r, false, false, true, &[]).is_err());
        assert!(!out.exists(), "refused before running anything");
        register_via(Kind::Claude, &claude, &c, &r, false, true, true, &[]).unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        let calls: Vec<&str> = text.split("--call\n").filter(|s| !s.is_empty()).collect();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].starts_with("mcp\nremove\n--scope\nuser\nworktree-explorer\n") && calls[1].starts_with("mcp\nadd\n"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn a_claude_inside_the_scan_folder_is_not_run() {
        let d = tmp("plantedclaude");
        let cli = fake_cli(&d);
        let root = d.join("code");
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let (claude, out) = fake_claude(&repo, false);
        let err = register_via(Kind::Claude, &claude, &cli.to_string_lossy(), &root.to_string_lossy(), false, false, false, &[]).unwrap_err();
        assert!(err.contains("inside the folder to scan or a repository shown in the app") && !out.exists(), "{err}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_claude_is_reported_with_its_message() {
        let d = tmp("fail");
        let cli = fake_cli(&d);
        let (claude, _) = fake_claude(&d, true);
        let root = d.join("code");
        std::fs::create_dir_all(&root).unwrap();
        let err = register_via(Kind::Claude, &claude, &cli.to_string_lossy(), &root.to_string_lossy(), false, false, false, &[]).unwrap_err();
        assert!(err.contains("boom"), "{err}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Registers with the real Claude Code, in the real user config: run by hand with `CLI=<worktree-explorer-cli> ROOT=<folder> cargo test -- --ignored registers_with_real_claude`.
    #[test]
    #[ignore = "edits the user's Claude Code config"]
    fn registers_with_real_claude() {
        let (cli, root) = (std::env::var("CLI").expect("set CLI"), std::env::var("ROOT").expect("set ROOT"));
        let ran = register(Kind::Claude, &cli, &root, false, status(Kind::Claude, "", &[]).registered, &[]).unwrap();
        println!("{ran}");
        let s = status(Kind::Claude, "", &[]);
        assert!(s.registered && !s.allow_writes, "{s:?}");
        assert_eq!(s.root.as_deref(), Some(root.as_str()));
    }
}
