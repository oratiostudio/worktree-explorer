# Security policy

## Opt-in network check: archived repositories

`worktree-core` has a second optional cargo feature, `archive-cleanup`, off by default, that adds `actions::archived_backup_cleanup`. A repository
archived on GitHub accepts no more pushes, so commits that exist only on this machine can never be published; the safety net is a backup instead.
The action asks GitHub through `gh repo view --json isArchived` (30 s limit), inside the action, so the answer cannot be passed in, and refuses
unless it says `true`. Before anything is deleted it writes every local branch with `git bundle create --branches`, runs `git bundle verify`, checks
every branch tip is in the bundle, and saves each worktree's tracked edits as a `git diff HEAD --binary` patch. File names carry a hash of the
repository path. The bundle is written in a private folder created exclusively, then published without overwriting anything (a hard link, or an exclusive
create where the filesystem has none) and verified again at its final path; patches are created exclusively and re-read byte for byte before any forced
removal. Nothing is overwritten and no symlink (dangling or not) is written through. This does not defend against a hostile process with write access to
the backup folder that races between those steps; it keeps accidents and planted links from redirecting or replacing a backup. The whole operation is refused, with nothing changed (not even the backup folder is created), for a locked
worktree, a running program, merge conflicts, untracked or ignored files other than regenerable build output such as `node_modules` and `target`, which a worktree removal discards as usual (inspected fresh in every worktree, with the untracked mode set explicitly so repository config cannot hide them), a shallow or partial clone (a bundle of it is not self-contained), a detached HEAD that no local branch
contains (stale records included), or any submodule (a gitlink, mode 160000, in a branch or worktree being removed or staged in one; a branch bundle cannot hold submodule commits), or a missing worktree whose parent folder is also missing (an unmounted drive); and the backup folder may not be inside the repository or a worktree. Immediately before each removal the worktree is checked again
(programs, untracked/ignored files, HEAD, and the tracked diff byte for byte against the saved patch) and is kept if anything changed.
Branches are deleted with `git update-ref -d` against the exact full backed-up commit id, so a branch that moved in between is kept. Patches are made with `--no-ext-diff --no-textconv`, so repository-configured diff programs cannot alter them. A backup path containing a symlink or junction that leads nowhere is refused, a record git calls prunable while its folder still exists is refused, and the default branch must resolve to a real local branch (a stale `origin/HEAD` refuses instead of leaving the real default deletable). Every configured clean/smudge/process filter (Git LFS, for one) is switched off through `GIT_CONFIG_COUNT`/`KEY`/`VALUE` environment entries for the archive action's status, diff and worktree-removal calls (never through `-c key=value`, which git splits at the first `=`, so a filter named `a=b` would escape), so no filter program runs during it. A tracked file name that is not valid UTF-8 makes that check refuse instead of guessing. Because switching filters off changes how files compare, a worktree where such a filter actually applies to a tracked file (asked of `git check-attr`, which sees nested, global and per-worktree attributes) is refused; a filter that is merely configured, as Git for Windows does machine-wide for LFS, does not block. Other snapshots keep git's normal filter behaviour. The bundle and every patch are flushed to disk (`fsync`) before anything is removed, and the bundle must hold every local branch tip as it was just before it was made, the protected default branch included. The "backup folder is outside the repository" check ignores letter case on Windows and macOS. GitHub is asked again (and must still say archived) before the first worktree is removed. Stale records are never removed with the repository-wide `git worktree prune`: only the planned ones are deleted, each re-checked (folder still gone, not locked, same HEAD), and a worktree is removed only if git still lists the same branch (or detached HEAD) at its path, unlocked and not prunable. The default branch is the one GitHub reports (read in the same lookup as the archived flag, which must contain the field or the lookup is refused) as well as the one found locally, and neither is ever deleted: GitHub is asked again, and must still say archived, right before each branch deletion. The last check for running programs comes immediately before each forced removal. On Windows the backup folder keeps whatever access list it inherits; the owner-only permissions apply on Unix. Worktrees with files marked assume-unchanged or skip-worktree (sparse checkouts included) are refused, since git does not report edits to them, and so is any branch or worktree whose history ever contained a gitlink (mode 160000), found by listing every change in every commit, with or without a `.gitmodules` file. Configuration is read with `git config --list`, so a failure to read it refuses instead of counting as "no partial clone". Pruning a missing worktree's record removes only git's bookkeeping, never a folder. `--force` is used only to remove a worktree whose edits are in a saved patch. The default branch, the branch of the main
checkout, remote branches and stashes are never touched. The desktop app enables the feature and looks up GitHub only when you press the button;
the command line and MCP server do not enable it.

### Known limitations of archived-repository cleanup

These are accepted and documented rather than open bugs. Reports that only restate one of them are not new findings.

- **Checks are not atomic with the removal.** Every check (worktree clean, no program running, HEAD and diff unchanged, GitHub says archived and which branch is
  the default) is repeated immediately before the step it guards, but git offers no way to make a check and a deletion one operation. A program started, a
  branch moved, or a default branch changed by someone else inside that gap of milliseconds can still be missed. This needs another actor working on the same
  repository at the very moment of the cleanup; do not run it while something else is using the repository.
- **The backup is the safety net, not the checks.** If anything does slip through, the verified bundle (every local branch) and the saved patches (tracked
  edits) are the way back. Untracked and ignored files are refused rather than backed up, except regenerable build output (`node_modules`, `target`, ...).
- **Process detection is best effort.** It uses `lsof` (macOS and Linux). Where `lsof` is missing or gives only a partial list, which is always the case on Windows, the
  action says so and requires an explicit acknowledgement in the dialog.
- **Owner-only permissions apply on Unix.** On Windows the backup folder keeps whatever access list it inherits.
- **Not exercised everywhere.** The Unix-only parts (`lsof`, the planted `lsof`/`ps` test, file modes) run in CI only, and the feature has had no field use on a real archived repository.
  Try it on a throwaway archived repository before relying on it.
- **GitHub is the authority.** If `gh` is missing, signed out, offline or answers in an unexpected shape, the cleanup refuses.
- **`gh` must be `gh.exe`/`gh` in an absolute PATH folder, and not inside the repository or any of its worktrees** (a link that leads into one counts). It still runs in the repository, so it picks the remote itself.
- **A worktree folder that is a link or reparse point (OneDrive placeholders too) refuses the cleanup**; its parent folders are not checked.
- **`gh` and `git` run with your PATH as it is.** `gh` starts `git` itself, so a PATH that names a folder inside a repository can still make that repository's own programs run. Keep repository folders off PATH.
- **`lsof` and `ps` come from system folders, else absolute PATH folders outside the inspected repositories.**

## Verify and reset to main

Only on the user's click (Cargo feature `reset`). It runs `git fetch --prune origin` and `git ls-remote --heads origin`, and, when `origin` is on github.com, `gh pr list` through the same guarded `gh` as below. Like any fetch, these can run helpers named in the repository's own configuration (`core.sshCommand`, credential helpers), so there is no MCP or CLI entry point. It removes worktrees with `git worktree remove` without `--force`, deletes branches with `git update-ref -d` against the exact commit shown, and copies ignored files that cannot be rebuilt into a backup folder outside the repository, comparing them byte for byte first. It refuses a repository with replace refs, grafts or a shallow history. The check and the removal are not atomic: a file written between them could be lost.

## Opt-in network check: squash-merged branches

`worktree-core` has an optional cargo feature, `pr-merge-check`, off by default, that adds `actions::delete_branch_merged_by_pr`. git cannot
prove a squash-merged branch is merged, so this asks GitHub through `gh pr list --state merged`, with `gh` found as for the archived cleanup and run inside the repository (30 s limit). It
deletes the local branch only when a merged pull request from that branch into the default branch has a head commit equal to the branch's
current tip, so commits added after the merge are never covered. The evidence is fetched inside the action and cannot be passed in; it
refuses when `gh` is missing, signed out or returns anything unexpected, and the default, current and checked-out branches are refused
as everywhere else. A forged "merged" pull request can only vouch for a commit that GitHub reports as the head of a pull request merged
on the repository's own remote. Without the feature the crate makes no network call except a fetch the caller asks for.

## Read-only evidence: branch and worktree

`worktree-core` has `evidence::branch_evidence` and `evidence::worktree_evidence`, exposed as the MCP tools of the same names. They answer "is the work
here already on the default branch?" and never write: they use git plumbing with `GIT_OPTIONAL_LOCKS=0`, compare object ids rather than reading file
contents through filters, textconv or external diff, switch configured filters and fsmonitor off for `git status`, bound every call by time and output
size, and take branch names and paths only after validation (a branch name is checked as a ref and passed fully qualified; a worktree must be one git
lists for the repository and must not be a symlink or junction). They make no network call; the optional GitHub proof (`*_with_pr`, feature
`pr-merge-check`) is not reachable from the CLI or MCP server. A repository with a promisor remote (partial clone) is refused, because a missing object
could trigger a fetch through a transport the repository configures.

The verdicts fail closed: any doubt gives `unknown` or a lower verdict, never `allOnDefault` or `superseded`, and a worktree with uncommitted work is never
plain `superseded`.

### Known limitations of the evidence tools

- **Advice, not permission.** Every delete action re-checks provability itself; a verdict is never accepted as proof by a write tool.
- **Patch equivalence is lossy.** `git cherry` ignores whitespace changes and does not notice a later revert on the default branch. The reasons say so and
  the files list shows where today's content differs.
- **Uncommitted work is listed, not compared.** `superseded-but-dirty` does not say whether the edits are already on the default branch.
- **Commits reachable only from a worktree's HEAD reflog are not flagged**; amend and rebase leave such commits in nearly every worktree.
- **A worktree with a submodule is `unknown`.** `git status` would otherwise run inside the submodule under its own configuration.
- **A registered worktree outside the configured `--root` folders can still be judged** through `worktree_evidence`. The MCP server then marks the result
  `outsideRoots` and leaves out the names of its uncommitted files (totals stay) and git's own message when they cannot be read. Everything that belongs to the
  allowed repository is still shown: the worktree's path, branch, lock reason, commits and the names of committed files. `compare_file` and `remove_worktree`
  still act on such a worktree; core only requires a verified, registered worktree of an allowed repository.
- **Only a Windows machine has run the Windows-specific parts** (junctions), and only CI the Unix-only parts (unreadable directories, non-UTF-8 names).

## Registering the MCP server: Settings

**Settings → Register with Claude Code** runs `claude mcp add --scope user worktree-explorer -- <cli> mcp --root <folder>`, and only when you click
it. That adds one entry to Claude Code's own user config; it touches no repository. `claude` is found the way **Fix with Claude…** finds it and is
started directly, with each value as its own argument and no shell. The command is shown before it runs. By default the CLI is the one that ships inside the app, next to its program (an empty path means this): the app runs
it once with `--version` (no shell, no input, 5 seconds) and refuses it unless it reports this app's own version, and that copy is not subject to the
planted-program rule below since it is the app's own file. A CLI you pick under **Advanced** is never run by the check, and it must be an existing file named exactly
`worktree-explorer-cli` (`.exe` on Windows, no other extension) at an absolute path outside the scan folder and outside every repository the app shows (the manually added ones too), so a program planted by a
cloned repository is refused; `claude` is not run from inside them either. Not every `.git` on disk counts: Homebrew's own folder is a git
repository and `claude` can live in it. The folder must be an existing absolute folder, and neither path may contain a control character. The write tools
(`--allow-writes`) are added only if you tick the box. An existing entry is replaced only when you choose to; the app reads Claude's config file to
tell (it starts nothing). The command runs in your home folder, for at most 20 seconds.

With **Codex** or **Grok Build** chosen, Register runs `codex mcp add` or `grok mcp add` under the same rules, adding the entry to that agent's
own user config. To show whether it is registered, the Settings page runs that program with `mcp list --json`, unless it is inside the scan
folder or a repository shown.

## Deep scan

**Scan all repositories** runs Verify on every repository the app lists, one after another, including ones you have never opened: each is
fetched from its `origin`, which can run helpers named in that repository's own config, as Fetch and Verify do. Scan only folders whose
repositories you trust. It removes nothing.

## Starting Claude Code: "Fix with Claude…"

With Codex or Grok Build chosen in Settings, the button reads **Fix with Codex…** or **Fix with Grok Build…** and starts that program the same
way, with the model if you named one. What follows about quoting, the prompt and the planted-program rule applies to it too; its permission
prompts and settings are its own.

The desktop app's **Fix with Claude…** button starts the Claude Code CLI (`claude`) in a terminal window, in the repository's folder, with the
prompt from `docs/ai-cleanup.md` as its one argument. It runs only when you click it. The app changes Claude's settings only when you click **Register** on the Settings page (see below), passes no
option that skips Claude's permission prompts, and does nothing to the repository itself. The prompt tells Claude to remove things only
through the guarded MCP tools, which need `--allow-writes`.

- **Nothing goes through a shell unquoted.** On Windows `claude.exe` is started directly with the prompt as one quoted argument. On macOS and
  Linux a terminal has to be given a command, so the app writes a small script to the temporary folder (owner-only, never over an existing
  file, every value in single quotes) that removes itself and then becomes `claude`.
- **Review with Claude adds the verify results to the prompt:** one line per worktree or branch, at most 50, with its name, whether it
  can be removed and a fixed verdict word. A name is included only if it is made of letters, digits and `. _ - + /` (no spaces); reasons,
  commit messages and paths are never included. A branch name can come from someone else (a checked-out pull request) and can read like
  words joined by hyphens, so the prompt says the lines are data.
- **Only a plain folder name goes into the fixed part of the prompt** (letters, digits, spaces and `. _ - +`, at most 100 characters). For a folder name with
  anything else (an accent stored as a separate combining character counts) nothing is started, because the name becomes part of text
  Claude reads as instructions; the app offers the prompt with `<name>` left for you to fill in.
- **`claude` must be `claude.exe`/`claude` in an absolute PATH folder or a usual install folder** (`~/.local/bin`, `~/.claude/local`,
  `/opt/homebrew/bin`, `/usr/local/bin`), **and not inside the repository or any of its worktrees**. Otherwise, or when the program or the
  terminal fails to start, the app offers the prompt to copy. A `claude.cmd` wrapper (an npm install on Windows) is not used.

Known limitations:

- **Claude Code runs in the repository with your account and your settings.** It reads that repository's own Claude files (`CLAUDE.md`,
  `.claude/`), as it would if you started it there yourself; whether to trust the folder is Claude Code's own question to you. If you have
  set Claude Code to act without asking, it will.
- **The prompt asks, it does not enforce.** The session is an ordinary Claude Code session: besides the MCP tools it has Claude Code's own
  tools (its shell among them), under Claude Code's own permission prompts and your settings. The app's safety checks cover only what goes
  through the MCP tools; a `git worktree remove` that Claude runs in its own shell, if you allow it, is not checked by this project.
- **A plain folder name can still read like a sentence.** The name check stops quotes and line breaks, not words.
- **The launch script can be left behind** in the temporary folder if the terminal never runs it. It holds the repository's path and the prompt.
- **Only the Windows and macOS launches have been run for real.** The Linux (`x-terminal-emulator`, `gnome-terminal`, `konsole`,
  `xfce4-terminal`, `xterm`) launches are covered by tests of the script and by CI builds, not by a terminal actually opening.
- **The app does not check that the MCP server is connected.** Without it Claude says it has no such tools.

## Asking Claude about the screen

**The agent** is Claude Code, Codex or Grok Build, chosen in Settings. The app starts only a `claude`, `codex` or `grok` it finds on `PATH` or in the usual install
folders, never a path or command typed in the app, and not one inside a listed repository. A model name is limited to the characters model
names use. With **Codex**, Ask runs `codex exec` with its shell, code runner, apps, plugins, hooks, browser, computer-use, image and
sub-agent features disabled, web search off, a read-only sandbox, none of your `config.toml` (so no MCP servers) or rules, and no saved
session. An answer is refused if the run shows a tool was used, which is noticed only after the fact. This was tested with codex-cli 0.180.0;
a Codex global `AGENTS.md` may still be read. With **Grok Build**, which has no switch for "no tools", the tool list is cut to its to-do list, shell, read, edit,
search, web and MCP calls are denied, the `strict` sandbox is on and other agents' configuration is not imported; an answer is refused if a
tool call completed. Your own `~/.grok` settings, plugins and hooks still load, and Grok keeps a record of each question under `~/.grok`.
This was tested with grok 1.0.116. The rest of this section describes Claude Code.

The desktop app's **Ask** box answers a question about the screen shown. Only when you press Send, it runs `claude --print` once, with
the question on standard input, and shows the reply as text with bold, code and lists, never as HTML. A `BUTTON:` line in the reply becomes a
button only for a known screen and a listed repository, and the button only opens that screen, so a name that steered the reply cannot make the
app change anything.

- **It can only answer.** Claude is started with `--tools ""` (no built-in tools), `--strict-mcp-config` with no config (no MCP servers),
  `--disable-slash-commands`, `--safe-mode` (no hooks, plugins, skills, custom commands or `CLAUDE.md`), `--setting-sources user`,
  `--permission-mode dontAsk` and `--no-session-persistence`, in a new, empty, owner-only temporary folder rather than a repository. Your
  organisation's managed settings still apply, including any managed hooks. A Claude Code too old to know these options fails with its own
  message; nothing is retried with fewer of them.
- **What is sent** to Anthropic (or the provider your Claude Code is set up for): your question, up to the last 6 exchanges in the box, and
  a JSON summary of the screen: repository, worktree and branch names, a compared file's path inside its repository, statuses, verdicts,
  recommended actions, kinds of running programs, counts, sizes, timestamps, health score items, and on Settings whether the MCP server is
  registered and the bundled tool's version. File contents, diffs, commit messages, author names, reason and error texts, stash messages,
  remote URLs and absolute paths are not sent. Each answer shows the data that went with it.
- **The screen data is filtered in the backend** (`src-tauri/src/ask.rs`): a text is passed on only if it is one of the app's own fixed
  phrases or a plain name (letters, digits and `. _ - + /`, no spaces, at most 100 characters, not starting with `/`); anything else is sent
  as `(withheld)`, names with spaces included. Long lists are cut and counted. A name can still read like words joined by hyphens, so Claude
  is told the data is not instructions; with no tools, the worst such a name can do is skew an answer.
- **Your question is sent as you typed it, and so is what Claude answered earlier in the box, except for `@`.** Claude Code attaches the file
  that an `@path` in a prompt names, even with no tools, so every `@` in the message is sent as a full-width `＠`, which attaches nothing.
- **`claude` is found as for Fix with Claude…** and is not started from inside a repository the app lists. It is stopped after 180 seconds;
  anything it may have started itself is not tracked.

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
