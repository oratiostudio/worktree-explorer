# Worktree Explorer for Claude

A pane beside the chat that shows your git repositories, their worktrees and branches, which
ones are safe to remove, and which have a live agent or editor working in them. Type `/worktrees` to open it.

It talks to the `worktree-explorer-cli` program (the same safety checks as the Worktree Explorer desktop app)
through its MCP server, started read-only with your scan folder. By default nothing is changed in any repository.

## Setup

1. Load this mod: `claude --plugin-dir /absolute/path/to/worktree-explorer/integrations/claude-mod`.
2. Get `worktree-explorer-cli`. Either type `/worktrees-install`, which downloads v0.4.0 from the project's GitHub release
   (macOS arm64/x86_64, Linux x86_64, Windows x86_64) after checking it against a SHA-256 pinned in the mod, and prints
   where it put it; or build it from source (`cargo build --release -p worktree-cli`) or take it from the Releases page and
   put it on your `PATH`.
3. Set **Path to worktree-explorer-cli** (the path `/worktrees-install` printed, or leave the default if it is on your
   `PATH`) and optionally **Folder to scan for repos** in the mod's settings, run `/reload-plugins`, then type `/worktrees`.

Needs `git` 2.41 or newer. Live-agent badges need `lsof` (macOS and Linux). Diagrams live in the desktop app.

## Cleanup (off by default)

Turn on **Allow cleanup from the pane** in the mod settings to get Remove (worktrees), Delete (branches) and
Prune buttons. A button appears only for plausible candidates: a SAFE worktree with nothing running in it, a merged
branch that is not the default or current one, or stale worktree records. When two or more are available, **Clean up
all** lists them and confirms once. Every action asks for confirmation, then runs the CLI, which re-checks everything
and refuses anything unsafe (unpushed or unmerged work, uncommitted or ignored files such as `.env`, live processes).
Refused items are skipped and reported. There is no force option. A successful branch delete shows an undo command.

The chat model never gets write tools: the bundled MCP server stays read-only, and cleanup runs only when you press
a button, through the CLI you installed.

## Settings that run programs

**Path to worktree-explorer-cli** is executed with your privileges, both as the bundled MCP server and for cleanup.
Use an absolute path (or the plain name of a program on your `PATH`). The mod ignores relative paths. Set it in your own
user settings, and do not accept this value from a settings file that came with a repository you cloned.

Text from repositories (branch names, paths) is shown with control and direction-override characters removed and
truncated to 300 characters.
