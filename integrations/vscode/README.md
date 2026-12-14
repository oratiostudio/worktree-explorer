# Worktree Explorer for VS Code (prototype)

A VS Code view of your repositories, worktrees and branches. It runs the
`worktree-explorer-cli` program on the folders you have open and shows what it reports: each
worktree's status and why, who is working in it, and the suggested action for each branch. An
**Open** button opens a worktree in a new window.

This is a prototype to test the approach: a thin extension over the existing command-line
tool, with no copy of the git logic. It does **not** clean anything up yet.

## Try it

You need Node 22 and `worktree-explorer-cli`. The extension finds the CLI itself: a path you set, else a copy it
downloaded, else one on your `PATH`; if none, it offers to download v0.1.0 from the project's GitHub release (macOS
arm64/x86_64, Linux x86_64, Windows x86_64). The file is accepted only if its SHA-256 equals the one pinned in
`src/release.ts`. Elsewhere, build it with `cargo build --release -p worktree-cli`.

```bash
cd integrations/vscode
npm install
npm run build
code --extensionDevelopmentPath "$PWD" /path/to/a/folder/with/repos
```

In the new window, run **Worktree Explorer: Show Worktrees** from the command palette and accept the download if asked
(**Worktree Explorer: Download Command-Line Tool** does it on demand). To use your own build, set `worktreeExplorer.cliPath`.

## Settings

| Setting | Meaning |
| --- | --- |
| `worktreeExplorer.cliPath` | The CLI: a bare command name on your PATH, or an absolute path. Default `worktree-explorer-cli`. |
| `worktreeExplorer.allowCleanup` | Off by default (read-only). On: Remove, Delete and Prune buttons appear. See Cleanup below. |
| `worktreeExplorer.scanRoots` | Folders to scan. Empty means the folders open in the window. |

All are machine-wide only, so a folder you open cannot choose which program the extension
runs. The extension refuses to run in untrusted workspaces and with a relative or
flag-bearing `cliPath`. It runs the CLI by argument list, never through a shell.

## Cleanup (off by default)

With `worktreeExplorer.allowCleanup` on, the page offers **Remove** (a worktree), **Delete** (a branch) and **Prune stale
records**. It offers a worktree only if the CLI calls it SAFE, it is not the main one or a stale record, and no process is
running inside it; without `lsof` (Windows) no worktree is offered. A branch is offered only when the CLI suggests Delete
and no worktree holds it. A click re-reads the repo, checks the action is still on offer, asks in a modal, then runs the
CLI (`remove-worktree`, `delete-branch`, `prune`) by argument list, which re-checks safety and refuses anything unsafe.
The result, with an undo command where there is one, is shown. The page sends back only a button number.

## How it is built

- `src/cli.ts` runs the CLI (`scan`, `snapshot`, `processes`, and the changing commands) and merges the results.
- `src/cleanup.ts` holds the rules for what is offered and how an action is run.
- `src/render.ts` builds the page. Every value is escaped, the page has a strict CSP, and the
  Open button sends only a number: the host looks up the path from the list it showed.
- `src/extension.ts` is the VS Code glue.

## Not done yet

- A "clean up all" button (cleanup is one item at a time).
- Reusing the desktop app's React UI, topology and history views in the webview.
- Remote (SSH, WSL) checks, other platforms (Linux arm64, Windows arm64), and publishing.
- Updating the pinned CLI version: after each release, bump `CLI_VERSION` and the hashes in `src/release.ts` (and `hooks/install.ts` in the Claude mod).
- Tested here by unit tests and against the real CLI from Node. It has **not** been run inside
  a VS Code window yet.

Windows has no live-process detection, as in the rest of Worktree Explorer.
