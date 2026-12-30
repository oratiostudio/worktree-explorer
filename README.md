<p align="center"><img src="assets/icons/app-icon.svg" alt="Worktree Explorer icon" width="128" height="128"></p>

# Worktree Explorer

A desktop app (Tauri 2 · Rust · React · Vite · Mermaid) that shows the state of your git repositories,
**worktrees** and **branches** at a glance — and helps you clean up the leftovers safely.

It is built for the situation where you move between machines, or run coding agents that create
worktrees, and end up with a pile of stale worktrees and merged branches nobody pruned.

## Screenshots

Taken against a small throwaway demo repository, so every state is on screen at once: a live program in a
worktree, uncommitted and unpushed work, an abandoned worktree whose folder is gone, one holding an ignored
`.env` file that blocks removal, and safe items. Paths shown are anonymized.

![Overview of all repositories](docs/screenshots/overview.png)

**Worktrees**: status, the reason, who is working in each, and which programs are live right now.

![Worktrees table](docs/screenshots/worktrees.png)

**Cleanup**: what is safe to remove, what must be protected first, and what is blocked and why. The equivalent
shell commands are shown, and nothing runs until you confirm.

![Cleanup tab](docs/screenshots/cleanup.png)

**Topology** and **History**: how worktrees, branches and the remote relate.

![Topology diagram](docs/screenshots/topology.png)
![History diagram](docs/screenshots/history.png)

## Features

- **Worktree health** — each worktree is classified `SAFE`, `NEEDS COMMIT`, `NEEDS PUSH`, `NEEDS MERGE`,
  `ABANDONED` or `CONFLICTED`, with the reason.
- **Who is working in it** — owner is inferred from worktree path, branch name and `Co-Authored-By` trailers
  (agent / agent-assisted / human), and a **live** indicator shows which programs (coding agents, editors,
  terminals) have a worktree as their working directory *right now*.
- **Branches** — merged / ahead / diverged / gone / abandoned, ahead-behind counts, upstream state, a
  recommended action and the proof behind it.
- **Multi-machine signal** — remote-only branches and unpushed local work stand out.
- **Cleanup** — select safe items and remove them. Every action is re-verified at execution time and
  restore commands are shown afterwards.
  A branch whose remote was deleted is not provably merged (a squash merge looks the same), so it is offered
  separately as **Clean up locally…**, behind a warning, a tick box and a restore command.
- **Repos** — pick the scan folder and add repos with the system folder dialog; a repo you added by hand can be
  removed from the list with its ✕ (the folder is never touched).
- **Topology** and **History** views drawn with Mermaid; **light / dark / dimmed / system** themes using
  GitHub's Primer design tokens, and diagrams re-theme live.

- **Ask** — a chat panel at the top of every screen for questions about what you are looking at ("why is this worktree kept?"). An
  answer can offer buttons that open the Overview or a repository's tab; a button only opens the screen. It runs your own
  [Claude Code](https://claude.com/claude-code), Codex or Grok Build (chosen in Settings, with an optional model) without a terminal, with its tools and MCP
  servers off, so it can answer and change nothing. **Fix with…** and the MCP registration in Settings use the same agent.
  **What is sent:** your question, the conversation in the box and the current screen's names (repositories, worktrees, branches, a compared
  file's path inside its repository), statuses, verdicts, counts, sizes and timestamps. Not file contents, diffs, commit messages, authors,
  reason or error texts, remote URLs or full paths. Each answer has **Data sent with this question** to show exactly what went. Nothing is
  sent until you press Send; it uses your account with that agent. See [SECURITY.md](SECURITY.md).
- **Fix with…** — one button per repository opens the agent chosen in Settings ([Claude Code](https://claude.com/claude-code) by default) in a terminal in that repository,
  started on the cleanup prompt from [docs/ai-cleanup.md](docs/ai-cleanup.md). The prompt asks Claude to review first and to remove only the
  rows you approve, through the guarded MCP tools; it is an ordinary Claude Code session, under Claude's own permission prompts. If Claude
  Code or a terminal cannot be found or started, the app offers the prompt to copy instead. **First time?** shows
  the one command that adds the MCP server. See [SECURITY.md](SECURITY.md).
- **Archived repositories** — press **Check if archived** on the Cleanup tab (it asks GitHub through `gh`). For an archived repo the app can
  **back up every local branch with `git bundle`, verify it, save uncommitted edits as a patch, and then clean up**, since nothing can be
  pushed any more. See [SECURITY.md](SECURITY.md).

## Verify and reset to main

For when the work in a repository is finished (the Cleanup tab). **Verify** fetches, asks `origin` which commits it holds now, and lists what can go. A worktree or branch can go only if its commits are in the default branch or another branch on `origin`, or were merged by a pull request (a matching patch is not enough, because it may have been reverted), and it has no open pull request. A worktree must also have no uncommitted or untracked files, no hidden (`assume-unchanged` or `skip-worktree`) files, no operation in progress and no program running in it.

**Remove** checks everything again, then removes those worktrees with `git worktree remove` (never `--force`), deletes their branches and fast-forwards the default branch. Ignored build folders (`node_modules`, `target`, `dist`, `build`, `gen` and the like) are deleted. Every other ignored file, and anything inside those folders that looks like a secret or a database, is first copied to a backup folder and compared byte for byte. Pull requests are only checked when `origin` is on github.com (through `gh`); for other remotes the branches on `origin` are the only proof.

**Deep scan** (Overview) runs Verify on every repository and lists what can go and why the rest stays, including how much of each
kept item is already on the default branch. It fetches and removes nothing; open a repository to remove. **Review with Claude** starts
Claude Code on those results (see [docs/ai-cleanup.md](docs/ai-cleanup.md)). Claude advises; removal stays with the guarded actions.

## Safety model

Reading is the default. The only code that changes a repository is `crates/worktree-core/src/actions.rs`, and it:

- re-reads the repo and re-proves safety at the moment of the action (never trusts the UI's earlier view);
- never uses `--force` (the one exception is cleanup of a repository GitHub reports as **archived**, which first writes a verified `git bundle` and a patch of uncommitted edits, and uses it only to remove a worktree whose edits are in that patch), never deletes remote branches, never removes the main checkout or default branch (only Pull and reset to main fast-forward them);
- refuses worktrees with uncommitted changes, unpushed or unmerged commits, a lock, or a running process inside (Pull, which only fast-forwards, ignores idle shells);
- uses `git branch -d` for merged branches, and `-D` only when every commit has a patch-equivalent in the default
  branch (rebase-merges and cherry-picks); the archived-repository cleanup instead deletes each branch with `git update-ref -d`
  against the exact commit it backed up, so a branch that moved in between is kept;
- returns an undo command (`git worktree add …` / `git branch <name> <sha>`, or a fetch from the bundle for the archived cleanup); when a name or path holds characters no Windows shell can quote safely (`"`, `$`, a backtick, `%`, a typographic double quote) no command is returned and the message says how to restore by hand
  for everything it removes.

**Pull** (Worktrees table, or `pull` in the CLI) fetches the branch's remote and fast-forwards it. It refuses a detached or diverged
branch, uncommitted changes, and a worktree that a program other than an idle shell is using. It is not offered over MCP, like fetch.

Squash merges cannot be proven from history alone, so those branches are shown as *Review* rather than *Delete*.

## Install

Download the installer for your OS from the [Releases](../../releases) page (macOS `.dmg`, Windows `.msi`/`.exe`,
Linux `.deb` / `.rpm` / `.AppImage`), or build it yourself below.

The command-line tool and MCP server are **inside the desktop app** (next to its program, for example
`Worktree Explorer.app/Contents/MacOS/worktree-explorer-cli`), and **Settings → Register with Claude Code** uses that copy. They also ship
separately as `worktree-explorer-cli-<version>-<platform>` archives (macOS arm64/x86_64, Linux x86_64, Windows x86_64) with `.sha256`
checksums, for use without the app. Unzip one, put the binary on your `PATH`, and see [Command line](#command-line) and
[Use it from an AI app](#use-it-from-an-ai-app-mcp).

> **Builds are not code-signed yet**, so your OS will warn the first time you open one. Verify the download first (see
> below), then:
>
> **macOS.** Drag the app to `/Applications`. If macOS says the app is "damaged" or offers only *Move to Trash* (there
> is no *Open* choice), the download carries a quarantine flag. Clear it, then open the app again:
>
> ```bash
> xattr -dr com.apple.quarantine "/Applications/Worktree Explorer.app"
> ```
>
> If macOS instead blocks it with an *Open Anyway* option, go to System Settings → Privacy & Security and choose
> *Open Anyway*. Only do either for a copy you downloaded from this project's Releases page.
>
> **Windows.** SmartScreen shows "unknown publisher": choose *More info* → *Run anyway*.

### Verify a download

Unsigned does not have to mean unverifiable. Every release file has a GitHub **build-provenance attestation**: a signed
record that this exact file was built from this repository by its release workflow. With the
[GitHub CLI](https://cli.github.com):

```bash
gh attestation verify <downloaded-file> --repo oratiostudio/worktree-explorer
```

It checks the file's hash against the attestation and fails if the file was changed or came from anywhere else. The CLI
archives also have `.sha256` files: `shasum -a 256 -c <archive>.sha256` (macOS/Linux) or `Get-FileHash` (Windows). A checksum
only catches a corrupted download. The attestation is the check that ties a file to this project's build.

**Runtime requirement on every OS:** `git` (2.41 or newer) available on your `PATH`.

## Build from source

You need **Node.js 20.19+ or 22.12+**, **Rust (stable)** via [rustup](https://rustup.rs), `git`, and the platform packages below.

| OS | Extra prerequisites |
|----|---------------------|
| **macOS** | Xcode Command Line Tools: `xcode-select --install` |
| **Windows 10/11** | [Microsoft C++ Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) ("Desktop development with C++"), the **MSVC** Rust toolchain (`rustup default stable-msvc`), and WebView2 (already installed on Windows 11) |
| **Linux (Debian/Ubuntu)** | `sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev` |
| **Linux (Fedora)** | `sudo dnf install webkit2gtk4.1-devel openssl-devel curl wget file libxdo-devel libappindicator-gtk3-devel librsvg2-devel && sudo dnf group install "c-development"` |
| **Linux (Arch)** | `sudo pacman -S webkit2gtk-4.1 base-devel curl wget file openssl xdotool libayatana-appindicator librsvg` |

Then, on the OS you are building for (Tauri does not cross-compile desktop bundles):

```bash
npm install
npm run dev:app         # run the app in development (checks tools, port 1420 and packages first)
npm run tauri build     # production installer for the current OS
```

The installer contains the command-line tool (a Tauri sidecar, `externalBin`). `npm run tauri build` adds
`src-tauri/tauri.bundle.conf.json`, which lists it, and builds it first with `scripts/prepare-sidecar.mjs` into
`src-tauri/binaries/` (not committed). That list is not in `tauri.conf.json` on purpose: it would make every `cargo check`, Clippy and
test build need the file, and Tauri would copy it over the real CLI binary in `target/`. `npm run tauri dev` builds the tool with
`cargo build -p worktree-cli` so it sits next to the app's program, where Settings looks for it. Run the Tauri CLI through `npm run tauri`;
a bare `tauri build` makes an installer without the tool, and Settings then says it is missing.

Installers land in `target/release/bundle/`:

| OS | Output |
|----|--------|
| macOS | `dmg/*.dmg`, `macos/Worktree Explorer.app` |
| Windows | `msi/*.msi`, `nsis/*-setup.exe` |
| Linux | `deb/*.deb`, `rpm/*.rpm`, `appimage/*.AppImage` |

macOS universal binary (Apple Silicon + Intel):

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
npm run tauri build -- --target universal-apple-darwin
```

### Releases (maintainers)

Pushing a tag such as `v0.1.0` runs `.github/workflows/release.yml`, which builds macOS (universal), Windows and
Linux installers on GitHub-hosted runners and attaches them to a **draft** release for review. Each installer and CLI
archive gets a build-provenance attestation (keyless, no secrets needed).

After publishing, bump the pinned CLI version and SHA-256s the integrations download (`integrations/vscode/src/release.ts` and
`integrations/claude-mod/hooks/install.ts`; the values are in the release's `.sha256` files).

```bash
git tag v0.1.0 && git push origin v0.1.0
```

### Tests and checks

```bash
npm run build                                            # typecheck + frontend build
npm test                                                 # UI tests + Rust workspace tests
cargo clippy --workspace --all-targets -- -D warnings
```

The VS Code prototype has its own checks:

```bash
cd integrations/vscode
npm ci
npm run build
npm test
```

### Browser-only development

`npm run dev` serves the UI without the Rust backend, reading JSON dumps from `public/mock/` (git-ignored):

```bash
cargo run -q -p worktree-core --example dump -- ~/GitHub public/mock
```

Cleanup actions are disabled in this mode.

## Command line

A CLI shares the same core, and therefore the same safety checks, as the app:

```bash
cargo run -q -p worktree-cli -- scan --root ~/code          # list repos
cargo run -q -p worktree-cli -- snapshot <repo> [--json]    # worktrees, branches, health
cargo run -q -p worktree-cli -- processes <repo> [--json]   # live processes in worktrees (macOS/Linux)
cargo run -q -p worktree-cli -- remove-worktree <repo> <path> [--yes]
cargo run -q -p worktree-cli -- delete-branch <repo> <branch> [--yes]
cargo run -q -p worktree-cli -- prune <repo> [--yes]
cargo run -q -p worktree-cli -- fetch <repo>
cargo run -q -p worktree-cli -- pull <repo> <path> [--yes]  # fast-forward only; needs `lsof`, so not on Windows
```

Changing commands ask you to type `yes` (without a terminal they refuse unless you pass `--yes`) and
refuse the same unsafe cases as the app; there is no force option. Exit codes: 0 ok, 1 failure or
refusal, 2 usage error. Fetching from a remote that is a local folder is refused by the hardened git
environment.

## Use it from an AI app (MCP)

`worktree-explorer-cli mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server over stdio, so any MCP-capable
app (Claude Desktop, Claude Code, and others) can inspect your repos. It is **read-only by default**.

```bash
cargo build --release -p worktree-cli      # binary: target/release/worktree-explorer-cli
```

Claude Code:

```bash
claude mcp add worktree-explorer -- /absolute/path/to/worktree-explorer-cli mcp --root ~/code
```

Claude Desktop (`claude_desktop_config.json`):

```json
{
  "mcpServers": {
    "worktree-explorer": {
      "command": "/absolute/path/to/worktree-explorer-cli",
      "args": ["mcp", "--root", "/absolute/path/to/your/code"]
    }
  }
}
```

| Tool | Needs `--allow-writes` | What it does |
| --- | --- | --- |
| `list_repos`, `repo_snapshot`, `active_processes` | no | Inspect repos, worktrees, branches, safety status and live processes |
| `compare_file` | no | Compare one file across a repo's worktrees (same path only): state per worktree and a unified diff for text files. Binary and large files are compared but never returned |
| `branch_evidence`, `worktree_evidence` | no | Read-only "is this superseded?" evidence for one branch or worktree: which commits are already on the default branch (ancestry, `git cherry`), which changed files are identical there today, and for a worktree its uncommitted work. Returns a `verdict` and `reasons`. Advice only: see [Cleaning up with AI](#cleaning-up-with-ai) |
| `remove_worktree`, `delete_branch`, `prune_worktrees` | yes | Guarded cleanup; each needs a `reason`, which is written to the server's stderr log |

Rules that hold however the server is started:
- Only repos found under the `--root` folders (default `~/GitHub`) can be named; anything else is rejected. A repo reached only through a linked worktree or a symlinked `.git` does not count, and the check is repeated on every call.
- Repos you added by hand in the desktop app are not shared with the command line or the MCP server. For the MCP server, pass each repository's own folder as a `--root`. Any `--root` replaces the default (`WORKTREE_EXPLORER_ROOT`, else `~/GitHub`), so list every folder you still want. Command-line repo commands such as `snapshot` take the repository's path directly.
- There is deliberately no fetch tool: `git fetch` runs helpers named in a repo's own config, so it stays a CLI command.
- Writes go through the same checks as the app and the CLI. There is no force option, and the "no process check" acknowledgement
  is not reachable, so without `lsof` worktree removal is refused.
- Repo content (branch names, commit messages) reaches the model, so treat it as untrusted. Refusals come from the code, not the model.
- Destructive tools carry `destructiveHint`, so clients that confirm tool calls will ask you first. Keep that on; enable
  `--allow-writes` only for sessions where you want cleanup.

### Cleaning up with AI

Ask Claude to review old worktrees and branches with the evidence tools, then clean up with the guarded ones. A prompt to start from is in
[docs/ai-cleanup.md](docs/ai-cleanup.md); the desktop app's **Fix with Claude…** button starts Claude Code on that same prompt. The evidence is
advice, not permission:

- **`allOnDefault` / `superseded`**: a rule named in `reasons` shows the work is already on the default branch.
- **`partlyOnDefault`, `uniqueWork`, `unique-work`**: some or all of it exists nowhere else. Keep it, or commit or move it first.
- **`superseded-but-dirty`**: every commit is on the default branch, but uncommitted changes would be lost. Nothing compares them with the default branch.
- **`unknown`**: the tool could not decide (a git failure, a partial clone, a locked or missing worktree, the main checkout, a submodule, ...). Treat it as keep.

The evidence tools make no network call and never write. A merge that only GitHub can prove (a squash merge whose content later changed) is not seen
by them, so `delete_branch` still has the final say.

## Integrations

Both integrations are thin front ends over `worktree-explorer-cli`: they hold no git logic of their own, so they get the
same safety checks as the app. Both need the CLI. If it is not installed, each can download the v0.1.0 CLI from the
[release](https://github.com/oratiostudio/worktree-explorer/releases/tag/v0.1.0) for you (macOS arm64/x86_64, Linux
x86_64, Windows x86_64): the version and every file's SHA-256 are pinned in the source, and a file that does not match is
discarded. On other platforms, or if you prefer, build it from source:

```bash
cargo build --release -p worktree-cli      # target/release/worktree-explorer-cli
```

### Claude

Two ways, which work together:

1. **MCP server**, so Claude can read your repos in chat. See [Use it from an AI app (MCP)](#use-it-from-an-ai-app-mcp) above.
2. **Claude pane**: [`integrations/claude-mod`](integrations/claude-mod) is a Claude mod that opens a pane beside the chat
   (type `/worktrees`) listing repos, worktrees, branches, safety status and live agents. Optional cleanup buttons
   (off by default) confirm first and run the CLI's safety checks.

   ```bash
   claude --plugin-dir /absolute/path/to/worktree-explorer/integrations/claude-mod
   ```

   Then set **Path to worktree-explorer-cli** in the mod's settings (an absolute path, or the name of a program on your
   `PATH`) and type `/worktrees`. The mod's [README](integrations/claude-mod/README.md) covers settings and cleanup.
   It is early: diagrams stay in the desktop app.

### VS Code (prototype)

[`integrations/vscode`](integrations/vscode) is a VS Code extension (read-only unless you turn on cleanup) that shows repos, worktrees and branches for the
folders you have open, with an **Open** button per worktree. Optional, confirmed cleanup buttons run the CLI's safety
checks. It is not published.
Run it from source:

```bash
cd integrations/vscode
npm install
npm run build
code --extensionDevelopmentPath "$PWD" /path/to/a/folder/with/repos
```

In the new window, run **Worktree Explorer: Show Worktrees** from the command palette. If the CLI is not on your `PATH`,
it offers to download it (or run **Worktree Explorer: Download Command-Line Tool**); or set `worktreeExplorer.cliPath`. Its [README](integrations/vscode/README.md) has the
settings and what is still to do.

## Roadmap

Ideas that are not built yet, roughly in the order they would be useful:

- **More settings.** The app's Settings page only registers the MCP server so far (Settings → Register with Claude Code). More options (for example the folders it scans,
  how it checks for stale refs, and what it asks before a cleanup).
- **AI settings: pick the agent.** **Fix with Claude…** only starts Claude Code. The settings page would let you choose the command-line agent
  it starts (Claude Code, Codex, or any other agent CLI you name) and how its prompt is passed to it. Whatever is chosen would still be launched
  the way `src-tauri/src/claude.rs` launches Claude Code today: a program found on an absolute path, every value quoted for the platform, and the
  repository name checked first.
- **Register the server for other agents.** Settings registers the MCP server with Claude Code only; the agent picker above would extend it to others.
- **A prompt for one worktree.** **Fix with Claude…** starts Claude Code on the whole repository. A per-worktree version would build the prompt
  from what the app already knows about that worktree (for example: "this worktree has 514 deleted files and no upstream").
- **"Is this superseded?" evidence in the app.** The MCP server already has it (`branch_evidence`, `worktree_evidence`); the desktop app does not
  show it yet. An optional GitHub merged-pull-request proof exists in `worktree-core` behind the `pr-merge-check` feature but is not wired to MCP or the UI.
- **Archive-aware bulk cleanup in the CLI and MCP server**, once the desktop flow has been used for a while.

## Platform support

| | macOS | Linux | Windows |
|-|-------|-------|---------|
| Repo / worktree / branch analysis | ✅ | ✅ | ✅ (best effort) |
| Cleanup actions | ✅ | ✅ | ⚠️ see below |
| Live "active now" detection (`lsof`) | ✅ | ✅ | ❌ not available — worktrees show as idle |

**Windows cleanup.** Branch deletion and pruning work as on other systems. Removing a worktree needs a process check, and
Windows has no `lsof`, so the desktop app asks you to tick a box confirming nothing is using the worktree before it will remove
it. The command line and the MCP server have no such box and refuse to remove worktrees on Windows.

Windows is built and tested in CI but has had the least hands-on use; please report issues.

## Quality and security

CI runs on pushes to `main` and on pull requests: typecheck, build, Rust tests and Clippy on Ubuntu, macOS and Windows,
`npm audit` and `cargo audit`, **CodeQL** (JavaScript/TypeScript, Rust, GitHub Actions) and dependency review.
See [SECURITY.md](SECURITY.md) to report a vulnerability and [CONTRIBUTING.md](CONTRIBUTING.md) to contribute.

## License

[MIT](LICENSE)

## Notes

- Results compare against `origin/<default branch>`; run **Fetch** first (the app warns when refs are stale).
- Live detection uses `lsof` and `ps` and only sees your own processes (macOS/Linux).
- `@github/mini-throttle` is pinned to 2.1.1 via `overrides` because 2.2.0 was published without its `dist` folder.
