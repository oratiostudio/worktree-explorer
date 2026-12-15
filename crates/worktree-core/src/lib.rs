//! Core logic for Worktree Explorer: hardened git access, live process detection and
//! guarded cleanup actions. Front ends (GUI, CLI, MCP) must call these and never shell
//! out to git themselves, so every safety check stays in one place.

pub mod actions;
pub mod compare;
pub mod git;
pub mod proc;
#[cfg(feature = "pr-merge-check")]
pub mod prmerge;
