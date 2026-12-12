# Worktree Explorer for VS Code (prototype)

A read-only VS Code view of your repositories, worktrees and branches. It runs the
`worktree-explorer-cli` program on the folders you have open and shows what it reports: each
worktree's status and why, who is working in it, and the suggested action for each branch. An
**Open** button opens a worktree in a new window.

This is a prototype to test the approach: a thin extension over the existing command-line
tool, with no copy of the git logic. It does **not** clean anything up yet.

## Try it

You need `worktree-explorer-cli` (build it with `cargo build --release -p worktree-cli`; prebuilt binaries come later)
and Node 22.

```bash
cd integrations/vscode
npm install
npm run build
code --extensionDevelopmentPath "$PWD" /path/to/a/folder/with/repos
```

In the new window, open Settings (User tab) and set `worktreeExplorer.cliPath` to the CLI binary's absolute path. Then run
**Worktree Explorer: Show Worktrees** from the command palette.

## Settings

| Setting | Meaning |
| --- | --- |
| `worktreeExplorer.cliPath` | The CLI: a bare command name on your PATH, or an absolute path. Default `worktree-explorer-cli`. |
| `worktreeExplorer.scanRoots` | Folders to scan. Empty means the folders open in the window. |

Both are machine-wide only, so a folder you open cannot choose which program the extension
runs. The extension refuses to run in untrusted workspaces and with a relative or
flag-bearing `cliPath`. It runs the CLI by argument list, never through a shell.

## How it is built

- `src/cli.ts` runs the CLI (`scan`, `snapshot`) and merges the results.
- `src/render.ts` builds the page. Every value is escaped, the page has a strict CSP, and the
  Open button sends only a number: the host looks up the path from the list it showed.
- `src/extension.ts` is the VS Code glue.

## Not done yet

- Cleanup actions (they would run the CLI after a confirm, as the Claude pane does).
- Reusing the desktop app's React UI, topology and history views in the webview.
- Shipping the CLI binary per platform, remote (SSH, WSL) checks, and publishing.
- Tested here by unit tests and against the real CLI from Node. It has **not** been run inside
  a VS Code window yet.

Windows has no live-process detection, as in the rest of Worktree Explorer.
