# Instructions for code review

This repository is a Git worktree and branch cleanup tool. Its destructive actions are all in `crates/worktree-core/src/actions.rs`.

## Archived-repository cleanup (`archive-cleanup` feature)

This is a deliberate, opt-in exception to the "never `--force`" rule: `actions::archived_backup_cleanup` only runs for a repository GitHub reports
as archived, after a verified `git bundle` backup and per-worktree patches. The desktop app enables it; the CLI and MCP server do not.

Its known limitations are listed in `SECURITY.md` under "Known limitations of archived-repository cleanup". Do **not** raise a new finding for:

- a check-then-act race where another process changes the repository in the milliseconds between a check and the step it guards (git has no atomic
  check-and-delete, and every check is already repeated immediately before its step);
- Unix-only behaviour that cannot be seen in a Windows run (`lsof`, file modes; process detection does not exist on Windows and needs the acknowledgement);
- the Windows backup folder using inherited permissions;
- anything the backup bundle and saved patches already recover.

Do raise a finding for a way to lose data **without** a prior verified backup, to delete outside the repository or backup folder, to run a repository-supplied program,
or to weaken a check that exists today. Please read `SECURITY.md` and the existing tests before commenting on this feature.

`gh repo view --json` takes `defaultBranchRef` (not `defaultBranchRefName`); this was verified against the installed `gh`.

## Branch and worktree evidence (`crates/worktree-core/src/evidence.rs`)

These functions are read-only advice (`allOnDefault`, `superseded`, ...), exposed as MCP tools. Their documented limitations are in `SECURITY.md` under
"Known limitations of the evidence tools". Do **not** raise a new finding for: patch ids ignoring whitespace or later reverts; uncommitted work being
listed but not compared with the default branch; reflog-only commits; a worktree with a submodule being `unknown`; a registered worktree outside the
configured roots being inspectable; or tests that are gated to one operating system. Do raise a finding for any write, any network call or repository-supplied
program in the default (non-feature) path, an option-injection or path-traversal route, or any way a doubtful case can end in `allOnDefault` or `superseded`.
