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
