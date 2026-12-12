# Spec: split into a core crate with three front ends

Status: phases 1 to 5 implemented, and phase 6 has a read-only pane MVP in `integrations/claude-mod` (spike passed on the desktop surface: pane placed, MCP connect and call work). The pane also has optional cleanup buttons (confirm, then CLI by argument vector; the chat model gets no write tools). Publishing the mod is not done. The MCP implementation choice is recorded in `docs/adr/0001-hand-written-mcp-server.md`.

## 1. Goal

Keep every git read and every destructive action in **one** Rust crate, and make each way of using it a thin front end:

1. **Tauri GUI** (exists today)
2. **MCP server and CLI** (built first)
3. **Claude mod**: an optional pane beside the chat in Claude Desktop

The safety checks are the product. They must not be copied, re-implemented or weakened by any front end.

## 2. Non-goals

- No generic "AI harness" that drives other apps. Integration goes through MCP only.
- No front end gets a way to skip a safety check (no force flag, no "trust me" parameter).
- No telemetry and no network calls beyond `git fetch` that the user asks for.
- No personal names, paths or skills in code or docs (the repo is public).

## 3. Current state

`src-tauri/` is a single crate (`worktree-explorer`, lib `worktree_explorer_lib`) holding:

| File | Role | Tauri-specific? |
| --- | --- | --- |
| `src/git.rs` (~1070 lines) | hardened git invocation, snapshot, classification, graph | no |
| `src/proc.rs` | live process detection via `lsof` and `ps` | no |
| `src/actions.rs` | guarded remove, delete, prune, fetch | no |
| `src/lib.rs` | `#[tauri::command]` wrappers and `run()` | yes |
| `tests/actions.rs` | 12 integration tests on throwaway repos | no |
| `examples/*.rs` | dev dump helpers | no |

The only Tauri dependency in the logic is `lib.rs`. The split is mostly moving files.

## 4. Target layout

A Cargo workspace at the repo root (Cargo requires workspace members to sit below the root, so a root manifest is needed). The Tauri crate stays in `src-tauri/`; `Cargo.lock` and `target/` now live at the root:

```
Cargo.toml                      # [workspace] members below
crates/
  worktree-core/                # library: git, proc, actions, types
  worktree-cli/                 # binary `worktree-explorer-cli` (CLI + MCP stdio server)
src-tauri/                      # Tauri GUI, depends on worktree-core
integrations/
  claude-mod/                   # optional, section 8
```

`worktree-core` has dependencies `serde` and `serde_json` only. It must not depend on `tauri`, `tokio`, or any MCP crate.

### 4.1 Core public API

Move the existing functions unchanged first, then tidy names:

```rust
// reads
pub fn discover(root: &str) -> Result<Vec<RepoRef>, String>;
pub fn snapshot(repo: &str) -> Result<Snapshot, String>;
pub fn process_check_available() -> bool;
pub fn active_processes(paths: &[String]) -> Result<Vec<Proc>, String>;

// writes: each one re-verifies at execution time
pub fn remove_worktree(repo: &str, path: &str, ack_no_process_check: bool) -> ActionResult;
pub fn delete_branch(repo: &str, name: &str) -> ActionResult;
pub fn prune_worktrees(repo: &str) -> ActionResult;
pub fn fetch(repo: &str) -> ActionResult;
```

All types derive `Serialize` with `camelCase`, as they do today, so the GUI frontend types in `src/lib/types.ts` do not change.

### 4.2 Policy layer (new, small)

Add `core::policy::Mode { ReadOnly, Guarded }` and pass it to a thin `Session` wrapper that the MCP server and CLI use:

- `ReadOnly`: write functions return `ActionResult { ok: false, message: "read-only mode" }` before touching git.
- `Guarded`: writes run, but through the same re-verification as today.

The GUI uses `Guarded` and keeps its own confirm dialog. The policy layer adds no new safety logic; it only gates whether a write is attempted.

## 5. Front end 1: Tauri GUI

- `src-tauri/src/lib.rs` keeps only `#[tauri::command]` wrappers that call `worktree_core::*`.
- Behaviour, CSP, capabilities and the frontend are unchanged.
- Acceptance: existing frontend builds and runs with no TypeScript changes; `cargo test` results are unchanged.

## 6. Front end 2: MCP server and CLI (build first)

Binary: `worktree-explorer-cli`, one executable with subcommands:

```
worktree-explorer-cli scan [--root DIR] [--json]
worktree-explorer-cli snapshot <repo> [--json]
worktree-explorer-cli processes <repo>
worktree-explorer-cli remove-worktree <repo> <path> [--yes]
worktree-explorer-cli delete-branch <repo> <name> [--yes]
worktree-explorer-cli prune <repo> [--yes]
worktree-explorer-cli fetch <repo>
worktree-explorer-cli mcp [--allow-writes]
```

The CLI is useful on its own and doubles as the test harness for the MCP tools. Writes ask for confirmation on a terminal unless `--yes` is passed.

### 6.1 MCP server

- Transport: **stdio** only for v1. No listening sockets.
- Default mode: **read-only**. Writes are exposed only when started with `--allow-writes`.
- Implementation: a small, pinned MCP crate or a hand-written JSON-RPC loop, whichever has fewer dependencies. Decide in the first PR and record it in an ADR.

#### Tools

Read tools (always on):

| Tool | Input | Output |
| --- | --- | --- |
| `list_repos` | `root?` | repos found under the scan root |
| `repo_snapshot` | `repo` | worktrees, branches, health, classifications and reasons |
| `active_processes` | `repo` | live processes by worktree, tagged agent or editor |

Write tools (only with `--allow-writes`):

| Tool | Input | Notes |
| --- | --- | --- |
| `remove_worktree` | `repo`, `path`, `reason` | no force option; ack for missing `lsof` is **not** a parameter |
| `delete_branch` | `repo`, `name`, `reason` | uses `-d`, or `-D` only when proven patch-equivalent |
| `prune_worktrees` | `repo` | refuses on unmounted-drive entries |
| ~~`fetch_repo`~~ | | removed after review: `git fetch` runs helpers named in the repo's own config (`core.sshCommand`, credential helpers), so a model must not trigger it. Fetch stays a CLI command. |

Rules for every tool:

- Tool results return the exact refusal reason from core, so the model can explain it.
- Successful deletes return the undo commands that core already produces.
- Annotations: read tools `readOnlyHint: true`; write tools `destructiveHint: true`.
- If process detection is unavailable, `remove_worktree` refuses. Only a human in the GUI can acknowledge that.
- `repo` and `path` must resolve inside a repo the server has discovered or the user configured. Arbitrary paths are rejected.

### 6.2 Threat model

Branch names, commit messages and file names are attacker-controlled text that flows into the model's context.

| Threat | Mitigation |
| --- | --- |
| Prompt injection via branch or commit text makes the agent delete work | Core re-verifies at execution time; no force path exists; writes are off by default |
| Agent targets a path outside known repos | Allow-list of discovered repos; reject others |
| Hostile repo config runs code | Already handled by the hardened git environment in core |
| Server exposed to other local users | stdio only; no sockets |
| Large repos hang the client | Core timeouts (60 s, 180 s for fetch); cap result sizes and truncate with a note |

### 6.3 Human approval

Two supported postures, documented in the README:

1. **Client-side confirmation** (default): the MCP client asks before calling a destructive tool. The server marks them `destructiveHint`.
2. **Propose in GUI** (optional, later): write tools queue a proposal that the user approves in the desktop app. Out of scope for v1.

### 6.4 Acceptance

- Every tool has a test that runs the CLI or the server against a throwaway repo.
- A test confirms that with no `--allow-writes`, every write tool refuses and the repo is unchanged.
- A test confirms that the refusal cases from `tests/actions.rs` (dirty, unpushed, ignored `.env`, live process) are refused through the MCP path with the same reason.
- A test confirms a path outside discovered repos is rejected.
- The README documents setup for Claude Desktop and Claude Code with a copy-paste config block.

## 7. Packaging

- CI builds `worktree-explorer-cli` for macOS, Linux and Windows alongside the app, and `release.yml` attaches the binaries.
- CodeQL, `cargo audit` and Clippy `-D warnings` run across the whole workspace.
- Any new dependency (for example an MCP crate) is pinned and reviewed under the existing dependency-review rules.

## 8. Front end 3: Claude mod (optional, after the MCP server)

A Claude Desktop mod can open a pane beside the chat. It has no DOM and no Node, so the React UI cannot be embedded.

- Location: `integrations/claude-mod/`, with `.claude-plugin/plugin.json`, `hooks/hooks.json` and `hooks/register.tsx`.
- It opens a pane (`$.ui.open`) listing repos, worktrees and branches with their status, and offers slash commands.
- It gets data by running `worktree-explorer-cli snapshot --json` through `$.process`. It contains **no git logic**.
- Writes go through the CLI or MCP path, so the same checks apply; the pane only offers a button that asks for confirmation first.
- Diagrams are not reproduced. The pane links to the desktop app for the Mermaid views.
- Risks to verify before committing to this: the mod APIs are specific to the Claude build, and how users install a mod and whether a mod may spawn a local binary are unconfirmed. Treat this as a spike with a go or no-go at the end.

## 9. Phases

| Phase | Work | Done when |
| --- | --- | --- |
| 0 | Land the current work (commit and push, first CI run green) | CI passes on all three OSes |
| 1 | Create the workspace, move `git`, `proc`, `actions` into `worktree-core`, point Tauri at it | `cargo test` and the frontend are unchanged; no behaviour change |
| 2 | Add `worktree-cli` with the read subcommands and JSON output | CLI tests pass |
| 3 | Add write subcommands with confirmation | refusal tests pass through the CLI |
| 4 | Add `mcp` subcommand: read tools, then write tools behind `--allow-writes` | section 6.4 acceptance met |
| 5 | Docs, release binaries, README setup for Claude Desktop and Claude Code | a fresh machine can follow the README |
| 6 | Claude mod spike | go or no-go recorded |

Phases 1 to 4 are each a separate PR. Phase 1 must contain no logic changes, so it can be reviewed as a pure move.

## 10. Risks and open questions

- **Refactor risk:** moving files can break the Tauri build or paths in `examples/`. Mitigation: phase 1 is move-only and gated on the existing tests.
- **MCP crate choice:** adds a dependency to a security-sensitive tool. A minimal JSON-RPC implementation may be safer. Decide in phase 4.
- **Windows:** live process detection is unavailable, so Windows MCP writes will refuse worktree removal unless a Windows detector is added. Document this.
- **Path allow-list source:** scan root only, or also a config file of manually added repos? The GUI supports manual add today, so the CLI should read the same list. Needs a shared config location.
- **Version pinning:** git 2.41 or newer is required (for `%(ahead-behind)`); the CLI must print a clear error otherwise.
- **Mod stability:** see section 8.
