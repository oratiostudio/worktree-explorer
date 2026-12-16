//! Launches the user's editor on a file or a pair of files. Nothing here reads or writes the
//! files: the editor does the editing. Commands are built as an argument vector and spawned
//! directly, never through a shell, from paths that `worktree_core::compare::working_file`
//! has already validated.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const DEFAULT_OPEN: &str = "code {path}";
pub const DEFAULT_DIFF: &str = "code --diff {a} {b}";

/// Split a template into words on whitespace; a double-quoted run keeps its spaces.
pub fn tokenize(template: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut quoted = false;
    for c in template.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                in_word = true;
            }
            c if c.is_whitespace() && !quoted => {
                if in_word {
                    out.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            c => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if quoted {
        return Err("unterminated quote in the editor command".into());
    }
    if in_word {
        out.push(cur);
    }
    Ok(out)
}

/// Turn a template into `[program, args...]`, substituting `{name}` placeholders. The program
/// word must be literal, so a path can never become the program, and no substituted value may
/// begin with `-`, so a path can never be read as an option.
pub fn build(template: &str, vars: &[(&str, &str)]) -> Result<Vec<String>, String> {
    let toks = tokenize(template)?;
    let Some(program) = toks.first() else {
        return Err("the editor command is empty".into());
    };
    if program.contains('{') || program.contains('}') {
        return Err("the program name in the editor command cannot be a placeholder".into());
    }
    for (_, v) in vars {
        if v.starts_with('-') || v.contains('\0') {
            return Err("refusing a path that could be read as an option".into());
        }
    }
    let mut argv = vec![program.clone()];
    for t in &toks[1..] {
        let mut word = t.clone();
        for (k, v) in vars {
            word = word.replace(&format!("{{{k}}}"), v);
        }
        if word.contains('{') && word.contains('}') {
            return Err(format!("unknown placeholder in the editor command: {t}"));
        }
        argv.push(word);
    }
    Ok(argv)
}

fn is_file(p: &Path) -> bool {
    p.is_file()
}

/// Find a program the way a shell would, plus the usual install spots for VS Code, since a
/// desktop app launched from the Dock or Start menu often has a minimal PATH.
pub fn find_program(program: &str) -> Option<PathBuf> {
    let direct = Path::new(program);
    if direct.components().count() > 1 {
        return is_file(direct).then(|| direct.to_path_buf());
    }
    let exts: &[&str] = if cfg!(windows) { &["", ".exe", ".cmd", ".bat"] } else { &[""] };
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for e in exts {
                let cand = dir.join(format!("{program}{e}"));
                if is_file(&cand) {
                    return Some(cand);
                }
            }
        }
    }
    if program == "code" {
        let mut spots: Vec<PathBuf> = vec![
            "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code".into(),
            "/usr/local/bin/code".into(),
            "/opt/homebrew/bin/code".into(),
            "/usr/bin/code".into(),
            "/snap/bin/code".into(),
        ];
        if let Some(h) = std::env::var_os("HOME") {
            spots.push(Path::new(&h).join("Applications/Visual Studio Code.app/Contents/Resources/app/bin/code"));
        }
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            spots.push(Path::new(&l).join("Programs/Microsoft VS Code/bin/code.cmd"));
        }
        return spots.into_iter().find(|p| is_file(p));
    }
    None
}

/// Whether the program a template names can be found.
pub fn available(template: &str) -> bool {
    tokenize(template).ok().and_then(|t| t.into_iter().next()).and_then(|p| find_program(&p)).is_some()
}

/// Start the editor and do not wait for it.
pub fn launch(argv: &[String]) -> Result<(), String> {
    let program = find_program(&argv[0]).ok_or_else(|| format!("could not find `{}`; set the editor command", argv[0]))?;
    let mut cmd = Command::new(program);
    worktree_core::git::hide_window(&mut cmd);
    cmd.args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("could not start the editor: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_with_quotes() {
        assert_eq!(tokenize("code --diff {a} {b}").unwrap(), ["code", "--diff", "{a}", "{b}"]);
        assert_eq!(tokenize(r#""/My Apps/code" {path}"#).unwrap(), ["/My Apps/code", "{path}"]);
        assert!(tokenize(r#"code "{path}"#).is_err());
        assert!(tokenize("   ").unwrap().is_empty());
    }

    #[test]
    fn builds_an_argument_vector_without_a_shell() {
        // A path with spaces and shell metacharacters stays one argument, unchanged.
        let nasty = "/tmp/a b/$(touch pwned);`x` & y.md";
        let argv = build(DEFAULT_OPEN, &[("path", nasty)]).unwrap();
        assert_eq!(argv, ["code", nasty]);
        let argv = build(DEFAULT_DIFF, &[("a", "/x/1"), ("b", "/x/2")]).unwrap();
        assert_eq!(argv, ["code", "--diff", "/x/1", "/x/2"]);
        let argv = build("vim -d {a} {b}", &[("a", "/x/1"), ("b", "/x/2")]).unwrap();
        assert_eq!(argv, ["vim", "-d", "/x/1", "/x/2"]);
    }

    #[test]
    fn refuses_option_like_paths_and_bad_templates() {
        assert!(build(DEFAULT_OPEN, &[("path", "-rf")]).is_err());
        assert!(build(DEFAULT_OPEN, &[("path", "--eval=x")]).is_err());
        assert!(build("{path} --x", &[("path", "/x")]).is_err(), "a path cannot be the program");
        assert!(build("code {nope}", &[("path", "/x")]).is_err(), "unknown placeholder");
        assert!(build("", &[]).is_err());
    }

    #[test]
    fn finds_programs_without_launching_them() {
        assert!(find_program("definitely-not-an-editor-xyz").is_none());
        assert!(!available("definitely-not-an-editor-xyz {path}"));
        #[cfg(unix)]
        assert!(available("sh {path}"));
    }
}
