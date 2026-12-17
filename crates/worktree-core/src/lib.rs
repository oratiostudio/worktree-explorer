//! Core logic for Worktree Explorer: hardened git access, live process detection and
//! guarded cleanup actions. Front ends (GUI, CLI, MCP) must call these and never shell
//! out to git themselves, so every safety check stays in one place.

pub mod actions;
#[cfg(feature = "archive-cleanup")]
pub mod archive;
pub mod compare;
pub mod evidence;
#[cfg(any(feature = "pr-merge-check", feature = "archive-cleanup"))]
mod gh;
pub mod git;
pub mod proc;
#[cfg(feature = "pr-merge-check")]
pub mod prmerge;
