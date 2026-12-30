//! Which AI agent the app starts, chosen in Settings: Claude Code, Codex or Grok Build. Only these can be chosen, and only programs found by the
//! search below are started: the UI names a kind and a model, never a path.

use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::path::PathBuf;

const MAX_MODEL: usize = 100;

#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Claude,
    Codex,
    Grok,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Kind::Claude => "Claude Code",
            Kind::Codex => "Codex",
            Kind::Grok => "Grok Build",
        }
    }

    pub fn program(self) -> &'static str {
        match self {
            Kind::Claude => "claude",
            Kind::Codex => "codex",
            Kind::Grok => "grok",
        }
    }
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct Choice {
    #[serde(default)]
    pub kind: Kind,
    /// Empty or absent: the agent's own default model.
    #[serde(default)]
    pub model: Option<String>,
}

impl Choice {
    /// The model to ask for, if one was typed. It becomes a program argument, so only the characters model names use are taken.
    pub fn model(&self) -> Result<Option<&str>, String> {
        let Some(m) = self.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) else { return Ok(None) };
        let plain = m.len() <= MAX_MODEL && !m.starts_with('-') && m.chars().all(|c| c.is_ascii_alphanumeric() || "._-:/".contains(c));
        if plain { Ok(Some(m)) } else { Err("the model name in Settings has characters a model name cannot have".into()) }
    }
}

/// The first `kind` program in the absolute folders of `path_var`, then in the usual install folders under each of `homes`. Only the program
/// itself is taken on Windows (`.exe`): a `.cmd` wrapper would put the prompt through `cmd.exe`'s own parsing.
pub(crate) fn find_in(kind: Kind, path_var: &OsStr, homes: &[PathBuf]) -> Option<PathBuf> {
    let name = if cfg!(windows) { format!("{}.exe", kind.program()) } else { kind.program().to_string() };
    let mut dirs: Vec<PathBuf> = std::env::split_paths(path_var).collect();
    for h in homes {
        dirs.extend([h.join(".local/bin"), h.join(".claude/local")]);
        if kind == Kind::Grok {
            dirs.push(h.join(".grok/bin"));
        }
        if kind == Kind::Codex {
            dirs.extend([h.join("Library/pnpm/bin"), h.join("Library/pnpm"), h.join(".local/share/pnpm"), h.join(".npm-global/bin")]);
        }
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    dirs.into_iter().filter(|d| d.is_absolute()).map(|d| d.join(&name)).find(|p| p.is_file())
}

pub(crate) fn find(kind: Kind) -> Option<PathBuf> {
    find_in(kind, &std::env::var_os("PATH").unwrap_or_default(), &crate::claude::homes())
}

/// What Settings shows about one agent. Nothing is started to find out.
#[derive(Serialize, Debug)]
pub struct Found {
    pub kind: Kind,
    pub path: Option<String>,
}

pub fn found() -> Vec<Found> {
    [Kind::Claude, Kind::Codex, Kind::Grok].into_iter().map(|kind| Found { kind, path: find(kind).map(|p| p.display().to_string()) }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_model_name_is_passed_on() {
        let with = |m: &str| Choice { kind: Kind::Codex, model: Some(m.into()) };
        assert_eq!(with(" gpt-5.1:high ").model().unwrap(), Some("gpt-5.1:high"));
        assert_eq!(with("").model().unwrap(), None);
        for bad in ["-c", "a b", "a;b", "$(x)", &"a".repeat(101)] {
            assert!(with(bad).model().is_err(), "{bad:?}");
        }
    }
}
