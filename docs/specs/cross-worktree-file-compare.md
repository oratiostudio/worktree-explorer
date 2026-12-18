# Spec: cross-worktree file compare

Status: implemented in 0.2.0 (phases 1 to 5). Integrations pick it up when their pinned CLI is bumped.

## 1. Goal

Pick a file in one worktree and see how every other worktree of the same repository holds it: identical, different, missing, or untracked. Open any pair as a read-only diff.

The motivating case: coding agents each work in their own worktree, and the user wants to see which of them touched a doc and how their versions differ.

## 2. Non-goals

- **No editing and no writes of any kind.** No copy-hunk, no "apply to worktree X", no save. Changes happen in the user's editor (section 7).
- No renamed or moved-file tracking. Matching is by identical relative path only (section 5).
- No whole-worktree or whole-branch diff in this version.
- No binary-file preview, no image diff.
- No network calls.

## 3. Behaviour

1. The user chooses a **subject worktree** and a **relative path** (from a file tree, or a fuzzy finder over that worktree's tracked and untracked files).
2. The app lists every other worktree of the repo with the state of that path (table below).
3. Selecting one opens a read-only diff: subject on one side, the chosen worktree on the other.
4. A **Content source** toggle switches between *Working tree* (default, includes uncommitted edits) and *Committed* (`HEAD` of each worktree). Detached or unborn worktrees are handled in section 9.

| State | Meaning |
| --- | --- |
| `identical` | Same bytes as the subject |
| `differs` | Both exist, bytes differ |
| `missing` | No file at that path in that worktree |
| `untracked` | On disk but not tracked by git (working-tree mode only) |
| `ignored` | On disk but git-ignored (working-tree mode only; listed, never previewed by default) |
| `binary` | Detected as binary; state shown, content blocked (section 6) |
| `too_large` | Over the size limit; state shown, content blocked (section 6) |
| `unreadable` | Permission or I/O error; reason shown |

`identical` and `differs` for blocked files (`binary`, `too_large`) are still reported using a size and hash comparison, so the user learns whether they differ without the content being read into the UI.

## 4. Safety rules

- The feature adds **read functions only** to the core crate. It must not call any function in `actions.rs`.
- Paths are validated before any read (section 8). A path from a front end is never joined onto a worktree root unchecked.
- Content is only read from known worktree roots of the given repo, never from an arbitrary path the caller supplies.
- File content is treated as untrusted text: rendered as plain text, never as HTML or markdown.
- Git is invoked through the existing hardened invocation in `git.rs` (no new ad hoc `Command::new("git")`).

## 5. Matching and "probably the same file"

**Same relative path only.** `docs/a.md` in worktree A is compared with `docs/a.md` in worktree B and nothing else.

On top of that, the app may *suggest* candidates, never confirm them:

- When the path is `missing` in a worktree, the app may offer **"Possible match"** entries: files in that worktree whose content is similar to the subject file (same blob hash, or a similarity score above a threshold, for example the same measure `git diff -M` uses, default 60%).
- A suggestion is labelled "Possible match, unconfirmed" and shows the path and similarity.
- Nothing is compared automatically. The user must click a suggestion to open it as a one-off diff; it is never added to the table's state, never cached as a link, and never changes any status.
- Suggestions are computed only for `missing` rows, only against text files within the size limit, and capped (at most 5 per worktree, bounded scan of at most 2,000 candidate files) so a large repo cannot stall the app. When a cap is hit the UI says so.

Implementation: similarity is the share of non-blank lines two files have in common (Dice coefficient on line multisets, threshold 60%, exact-content matches shown as such). It runs only when the user asks, for a `missing` row in working-tree mode, and reads at most 200 candidates after dropping files whose size cannot match. The user opens a suggestion with a one-off pair compare (`compare_pair`); the table row stays `missing`.

## 6. Size and file-type limits

Constants live in core, are the same for every front end, and are not overridable by a request parameter.

| Limit | Default | Notes |
| --- | --- | --- |
| Max previewable file size | 512 KiB | Per file, per side |
| Max total bytes per compare request | 4 MiB | Across all worktrees in one listing |
| Max worktrees compared per request | 32 | Excess is reported, not silently dropped |
| Max diff lines rendered | 5,000 | Beyond that: "diff truncated", with a hint to open in the editor |

**Binary detection:** a file is binary if its first 8 KiB contains a NUL byte, or is not valid UTF-8. Binary files are **blocked by default**: state and size are shown, content is never sent to the UI. Only text files can be previewed. (Non-UTF-8 text such as Latin-1 is treated as binary in v1 rather than guessed at.)

**Large files** are never read in full: size is checked from metadata first (`stat`, or `git cat-file -s` in committed mode), then the read is bounded.

There is no "preview anyway" override in v1. A user who needs the file opens it in the editor.

## 7. Open in editor

The app is read-only; editing happens in the user's editor.

- Each file row and the diff header have an **Open in editor** action that opens the file's absolute path in the user's editor, and an **Open diff in editor** action that runs the editor's diff mode for the pair (for VS Code: `code --diff <a> <b>`).
- Default editor is VS Code (`code` on the PATH, falling back to the macOS app bundle). A setting selects another command template, for example `<cmd> {path}` and `<cmd> --diff {a} {b}`.
- The editor is launched **by argument vector, never through a shell**, with paths that passed section 8 validation. A path beginning with `-` is passed after `--` or as an absolute path so it can never be read as an option.
- If no editor is found, the action is disabled with a tooltip saying why. A "Copy path" action is always available.
- Committed-mode content has no file on disk. "Open in editor" is disabled for that source, and the diff view stays the only way to read it.

Implementation: the commands are templates such as `code {path}` and `code --diff {a} {b}`, split into words (double quotes keep spaces) and run directly. The program word must be literal. Paths are resolved by `worktree_core::compare::working_file`, which requires a regular file inside a worktree of the repo, so a symlink out of the worktree is refused. Defaults look in PATH and the usual VS Code install spots, since a desktop app often has a minimal PATH. The templates are stored in the app's local storage.

The repository also ships a VS Code extension (`integrations/vscode`). The desktop app had no editor-launch code before this feature, so this spec added it; the extension gets no compare command for now (section 11).

## 8. Path validation

The relative path from a front end must satisfy all of:

- not empty, not absolute, no drive prefix;
- no `..` component after normalisation, no NUL;
- the resolved real path (symlinks followed) stays inside the worktree root. A symlink that points outside the root is reported as `unreadable: symlink escapes worktree` and is not followed;
- a symlink inside the root is shown as a symlink with its target text, not dereferenced for content.

The check is applied per worktree, since each has its own root.

## 9. Edge cases

- **Missing worktree folder** (abandoned): row shown as `unreadable: folder missing`; committed mode still works when the branch exists.
- **Detached HEAD / unborn branch**: committed mode uses the worktree's `HEAD`; if it does not resolve, the row shows `unreadable: no commit`.
- **Line endings**: CRLF vs LF differences are shown as differences, with a "Ignore whitespace/line endings" toggle for the diff view only. The `identical` state uses exact bytes.
- **Locked or prunable worktrees** are listed and compared like any other, with their existing badges.
- **Sparse checkout / files outside the sparse set**: reported `missing`, with the sparse note if detectable.
- **Case-insensitive filesystems**: `Docs/A.md` and `docs/a.md` are different paths on git and may be the same on disk. Matching uses the exact path string; no case folding.

## 10. Architecture

Follows `core-split-and-integrations.md`: all logic in `worktree-core`, front ends stay thin.

```rust
// worktree-core::compare, read-only
pub enum Source { WorkingTree, Committed }
pub enum FileState { Subject, Identical, Differs, Missing, Unreadable }
pub enum Tracking { Tracked, Untracked, Ignored, None }
pub enum Blocked { Binary, TooLarge, Budget, Ignored }

pub struct FileVersion {
    pub worktree: String,          // worktree root
    pub name: String,
    pub state: FileState,
    pub tracking: Tracking,
    pub size: Option<u64>,
    pub blob: Option<String>,      // git blob id, to compare without content
    pub text: Option<String>,      // only for previewable UTF-8 text
    pub blocked: Option<Blocked>,  // why content was withheld
    pub reason: Option<String>,    // for unreadable
}

pub struct Comparison { subject, path, source, versions: Vec<FileVersion>, skipped_worktrees: usize }

pub fn file_versions(repo: &str, subject: &str, rel_path: &str, source: Source) -> Result<Comparison, String>;
pub fn list_files(repo: &str, worktree: &str, source: Source, query: Option<&str>) -> Result<FileList, String>; // capped at 500
pub fn similar_files(repo: &str, subject: &str, rel_path: &str, in_worktree: &str)
    -> Result<Vec<SimilarFile>, String>;    // phase 5
pub struct SimilarFile { pub worktree: String, pub path: String, pub similarity: u8 }
```

Implementation note: the state table in section 3 is expressed as three fields: `state` (relation to the subject), `tracking` (tracked, untracked, ignored) and `blocked` (binary, too_large, budget, ignored). A blocked file still gets `identical` or `differs`, from its git blob id. `blob` is a git blob id (SHA-1 of the bytes) rather than a SHA-256, so core needs no hashing dependency.

- **GUI:** three Tauri commands wrapping the above; a new **Compare** tab in `RepoView`. The diff is computed in the UI from the two `text` values (a small diff library), so core only moves bytes and states.
- **CLI:** `worktree-explorer-cli compare <repo> <path> [--from <worktree>] [--committed] [--json]`, read-only.
- **MCP:** one read-only tool, `compare_file`, returning states and a unified diff per differing pair (same size limits). It gets no editor-launch tool.
- Editor launching (section 7) is a GUI-only concern and lives in `src-tauri`, not core.

## 11. Decisions

1. **Similarity threshold:** keep 60% line overlap; exact matches are marked as such. Still only suggestions.
2. **Diff in editor for committed content:** stays disabled. There is no file on disk, and the app does not write temp files.
3. **Integrations:** the VS Code extension and Claude mod pick up compare by bumping their pinned CLI to 0.2.0 after the release is published. No new compare UI in the extension for now.

## 12. Tests

- Core integration tests on throwaway repos with three worktrees: identical, differs, missing, untracked, ignored states in both sources.
- Binary file (NUL byte) and non-UTF-8 file: state reported, `text` is `None`.
- File at limit and one byte over: previewable vs `too_large`; whole-request byte budget enforced.
- Path validation: `..`, absolute, NUL, symlink escaping the root, path starting with `-`.
- Similar-file suggestion: renamed file appears only as an unconfirmed suggestion, never changes the row state; caps respected.
- Editor launch: argument vector is built without a shell (unit test on the command builder, no process spawned).
- CLI and MCP: JSON shape and size-limit behaviour match core.

## 13. Phasing

1. Done (#26): core `file_versions` + `list_files`, with limits, validation and tests.
2. Done (#27): CLI `compare` and MCP `compare_file`.
3. Done (#28): GUI Compare tab with read-only diff.
4. Done (#29): open-in-editor actions.
5. Done (#30): `similar_files` suggestions.
