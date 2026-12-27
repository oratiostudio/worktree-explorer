# Contributing

Thanks for helping! A few ground rules keep the project safe, because this app can delete branches and worktrees.

## Setup

See the README for prerequisites. Then:

```bash
npm install
npm run dev:app            # run the desktop app (checks tools, port 1420 and packages first)
npm run build              # typecheck + production frontend build
npm test                   # UI tests + Rust workspace tests
cargo clippy --workspace --all-targets -- -D warnings
```

The VS Code prototype has a separate package and test suite:

```bash
cd integrations/vscode
npm ci
npm run build
npm test
```

## Pull requests

- Keep changes focused and describe the behaviour change, not just the diff.
- **Anything that mutates a repository must go through `crates/worktree-core/src/actions.rs`**, re-verify safety at execution
  time, and come with a test in `crates/worktree-core/tests/actions.rs` showing it refuses the unsafe case. No `--force`.
- `worktree-core` makes no network call except a fetch the caller asks for. The one other is the opt-in `pr-merge-check` feature
  (`actions::delete_branch_merged_by_pr` and the read-only `evidence::branch_evidence_with_pr` / `worktree_evidence_with_pr`, which run `gh pr list`; the plain `branch_evidence` and `worktree_evidence`, and the MCP tools over them, make no network call and must stay that way); keep it
  behind that feature, look the evidence up inside the function rather than accepting it as a parameter, and test it through the
  private lookup seam. The other opt-in is `archive-cleanup`
  (`actions::archived_backup_cleanup`, which runs `gh repo view`); it is the only action allowed to use `--force`, and only after a
  verified `git bundle` backup. The desktop app enables it and calls it only on request; the CLI and MCP server do not enable it.
- The CLI, the MCP server and the app are thin front ends over `crates/worktree-core`. They must not run `git` themselves or
  add a way around a refusal (no force flags, no acknowledgement parameters for MCP tools). MCP changes need a test in
  `crates/worktree-cli/tests/mcp.rs` that drives the real binary.
- Don't commit real repository paths, dumps from `public/mock/`, tokens, or personal data.
- CI (build, tests, Clippy, CodeQL, audits) must pass. New or changed GitHub Actions must be pinned to a full
  commit SHA with the version in a trailing comment.
- At least one review is required before merging to `main`.

## Reporting security issues

Don't use public issues — see [SECURITY.md](SECURITY.md).

## Repository settings

`.github/rulesets/protect-main.json` is the branch ruleset for `main`: no deletion or force pushes, changes go
through a pull request with resolved review threads, and the CI checks must pass. GitHub applies rulesets to
private repositories only on a paid plan, so import it (Settings, Rules, Rulesets, New ruleset, Import a
ruleset) once the repository is public or on a plan that supports it. Repository admins can still merge through a
pull request. CodeQL and dependency review also start running once the repository is public.
