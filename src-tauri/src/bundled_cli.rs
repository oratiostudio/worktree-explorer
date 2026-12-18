//! The command-line tool that ships inside the app (Tauri's `externalBin`, staged by `scripts/prepare-sidecar.mjs`).
//!
//! Tauri puts it next to the app's own program, with the target triple removed from its name. Settings uses it by default and checks it
//! before offering to register it: the file exists, it runs, and it reports the same version as the app. Only this file is ever run by
//! the check; a program the user picks by hand is validated by `mcp_setup` but never started here.

use serde::Serialize;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The tool's file name, with no other extension (`.exe` only on Windows).
pub const CLI_FILE: &str = if cfg!(windows) { "worktree-explorer-cli.exe" } else { "worktree-explorer-cli" };
const LIMIT: Duration = Duration::from_secs(5);
/// What `--version` prints when the tool matches this app.
fn expected() -> String {
    format!("worktree-explorer-cli {}", env!("CARGO_PKG_VERSION"))
}

/// What Settings shows about the bundled tool.
#[derive(Serialize, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub ok: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub problem: Option<String>,
}

/// The bundled tool: a file with the tool's name in the folder of the app's own program, links resolved.
pub fn path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    std::fs::canonicalize(exe.parent()?.join(CLI_FILE)).ok().filter(|p| p.is_file())
}

/// Run `cli --version` (no shell, no input, at most `limit`) and return its first output line.
fn version_line(cli: &Path, limit: Duration) -> Result<String, String> {
    let mut child = Command::new(cli)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("it could not be started: {e}"))?;
    let mut out = child.stdout.take().ok_or("it gave no output")?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out.by_ref().take(4096).read_to_end(&mut buf);
        buf
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s,
            None if start.elapsed() > limit => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("it did not answer in time".into());
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    if !status.success() {
        return Err(format!("it exited with {status}"));
    }
    let text = String::from_utf8_lossy(&reader.join().unwrap_or_default()).into_owned();
    Ok(text.lines().next().unwrap_or("").trim().to_string())
}

/// Whether the tool at `cli` runs and matches `want` (the first line of its `--version`).
fn verify_with(cli: &Path, want: &str, limit: Duration) -> Result<String, String> {
    let line = version_line(cli, limit).map_err(|e| format!("The command-line tool that ships with the app did not run: {e}"))?;
    if line != want {
        return Err(format!("The command-line tool that ships with the app reports \"{line}\", not \"{want}\"; reinstall the app"));
    }
    Ok(line.trim_start_matches("worktree-explorer-cli ").to_string())
}

/// Run the bundled tool's `--version` and compare it with this app's version.
pub fn verify(cli: &Path) -> Result<String, String> {
    verify_with(cli, &expected(), LIMIT)
}

/// The bundled tool, found and verified.
pub fn check() -> Check {
    check_with(path(), &expected(), LIMIT)
}

fn check_with(found: Option<PathBuf>, want: &str, limit: Duration) -> Check {
    let Some(p) = found else {
        return Check { problem: Some(format!("The command-line tool is not beside the app ({CLI_FILE}); reinstall the app or pick one under Advanced")), ..Check::default() };
    };
    let path = Some(p.display().to_string());
    match verify_with(&p, want, limit) {
        Ok(version) => Check { ok: true, path, version: Some(version), problem: None },
        Err(problem) => Check { ok: false, path, version: None, problem: Some(problem) },
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(tag: &str, body: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("we-bundled-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join(CLI_FILE);
        std::fs::write(&f, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        f
    }

    #[test]
    fn a_tool_that_reports_the_apps_version_passes() {
        let f = script("ok", &format!("echo '{}'", expected()));
        let c = check_with(Some(f.clone()), &expected(), LIMIT);
        assert!(c.ok && c.problem.is_none() && c.version.as_deref() == Some(env!("CARGO_PKG_VERSION")), "{c:?}");
        assert_eq!(verify(&f), Ok(env!("CARGO_PKG_VERSION").to_string()));
    }

    #[test]
    fn a_different_version_a_stand_in_and_a_missing_file_are_reported() {
        let old = script("old", "echo 'worktree-explorer-cli 0.0.1'");
        let c = check_with(Some(old), &expected(), LIMIT);
        assert!(!c.ok && c.problem.as_deref().unwrap().contains("0.0.1") && c.path.is_some(), "{c:?}");

        // the stand-in `build.rs` writes is text with no interpreter line: it must not count as a working tool
        let d = std::env::temp_dir().join(format!("we-bundled-standin-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let standin = d.join(CLI_FILE);
        std::fs::write(&standin, "worktree-explorer sidecar placeholder: run `npm run sidecar`\n").unwrap();
        std::fs::set_permissions(&standin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let c = check_with(Some(standin), &expected(), LIMIT);
        assert!(!c.ok && c.problem.is_some(), "{c:?}");

        let c = check_with(None, &expected(), LIMIT);
        assert!(!c.ok && c.path.is_none() && c.problem.as_deref().unwrap().contains("not beside the app"), "{c:?}");
    }

    #[test]
    fn a_tool_that_fails_or_hangs_is_reported_and_stopped() {
        let bad = script("exit", "exit 3");
        assert!(verify_with(&bad, &expected(), LIMIT).unwrap_err().contains("did not run"));
        let slow = script("slow", "sleep 30");
        let t = Instant::now();
        let err = verify_with(&slow, &expected(), Duration::from_millis(300)).unwrap_err();
        assert!(err.contains("in time") && t.elapsed() < Duration::from_secs(5), "{err}");
    }

    #[test]
    fn it_runs_with_no_shell_and_ignores_what_it_prints_after_the_first_line() {
        let f = script("noisy", &format!("echo '{}'; echo 'rm -rf /'", expected()));
        assert!(verify(&f).is_ok());
    }
}

#[cfg(test)]
mod version_tests {
    /// The check compares the tool's `--version` with the app's, so a release that bumps one and not the other would make Settings refuse
    /// the bundled tool. This fails first.
    #[test]
    fn the_app_the_tool_and_the_tauri_config_share_one_version() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let version_in = |text: &str, key: &str| {
            text.lines().find_map(|l| l.trim().strip_prefix(key)?.trim().strip_prefix(['=', ':'])?.trim().trim_matches([',', '"', ' ']).to_string().into())
        };
        let cli = std::fs::read_to_string(dir.join("../crates/worktree-cli/Cargo.toml")).unwrap();
        let conf = std::fs::read_to_string(dir.join("tauri.conf.json")).unwrap();
        assert_eq!(version_in(&cli, "version").as_deref(), Some(env!("CARGO_PKG_VERSION")), "crates/worktree-cli/Cargo.toml");
        assert_eq!(version_in(&conf, "\"version\"").as_deref(), Some(env!("CARGO_PKG_VERSION")), "src-tauri/tauri.conf.json");
    }
}
