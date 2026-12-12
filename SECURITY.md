# Security policy

## Reporting a vulnerability

Please **do not open a public issue** for security problems. Use GitHub's private reporting instead:
**Security tab → "Report a vulnerability"** on this repository. Include what you found, how to reproduce it, and
the impact you expect. You'll get an acknowledgement, and we'll coordinate a fix and disclosure with you.

## Scope

Worktree Explorer runs on your machine, reads local git repositories by calling the `git` CLI, lists processes
with `lsof`/`ps`, and can remove worktrees and delete local branches. Issues of particular interest:

- a way to make the app delete or overwrite work that its safety checks should have protected;
- command or argument injection through repository data (branch names, paths, commit messages);
- anything that lets repository content run code or reach the app's IPC commands (e.g. via the webview);
- ways to make the MCP server act on a repo outside its `--root` folders, or to write while it is read-only, including
  through prompt injection in branch names or commit messages;
- weaknesses in the build/release pipeline.

## How the project defends itself

- Destructive operations live only in `crates/worktree-core/src/actions.rs`, re-verify safety at execution time, never use
  `--force`, and are covered by tests that build throwaway repositories (`crates/worktree-core/tests/actions.rs`). The app,
  the CLI and the MCP server all call that one module, and the MCP server is read-only unless started with `--allow-writes`.
- CI runs CodeQL (JavaScript/TypeScript, Rust, GitHub Actions), `cargo audit`, `npm audit`, Clippy, and dependency
  review on pull requests. Dependabot keeps npm, Cargo and GitHub Actions dependencies current.
- All third-party GitHub Actions are pinned to full commit SHAs, and workflows request least-privilege tokens.
- Release builds are produced by GitHub Actions from tagged commits. They are **not code-signed** yet.
