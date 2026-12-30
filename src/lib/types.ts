export type WorktreeStatus = "SAFE" | "NEEDS COMMIT" | "NEEDS PUSH" | "NEEDS MERGE" | "ABANDONED" | "CONFLICTED";
export type BranchStatus = "default" | "merged" | "ahead" | "diverged" | "gone" | "abandoned";
export type BranchAction = "Keep" | "Delete" | "Push" | "Open PR" | "Rebase" | "Review" | "Archive";

export interface Dirty { staged: number; modified: number; untracked: number; conflicted: number }
export interface Owner { kind: "agent" | "assisted" | "human" | "unknown"; hint: string }

export interface Worktree {
  path: string; name: string; branch: string | null; head: string; detached: boolean; isMain: boolean;
  locked: string | null; prunable: string | null; missing: boolean; dirty: Dirty;
  hasUpstream: boolean; upstreamGone: boolean; ignoredFiles: string[]; ahead: number; behind: number; uniqueVsDefault: number; patchEquivalent: boolean;
  lastCommitTs: number; lastAuthor: string; lastSubject: string; stale: boolean;
  status: WorktreeStatus; reasons: string[]; owner: Owner;
}

export interface Branch {
  name: string; sha: string; upstream: string | null; upstreamGone: boolean;
  aheadMain: number; behindMain: number; aheadUpstream: number; behindUpstream: number;
  lastCommitTs: number; author: string; subject: string; isDefault: boolean; isCurrent: boolean;
  worktree: string | null; merged: boolean; patchEquivalent: boolean; stale: boolean;
  status: BranchStatus; action: BranchAction; rationale: string; proof: string[]; deletable: boolean;
}

export interface RemoteBranch {
  name: string; lastCommitTs: number; author: string; aheadMain: number; behindMain: number;
  merged: boolean; hasLocal: boolean; note: string;
}
export interface Stash { name: string; message: string; ts: number }
export interface GraphCommit { sha: string; subject: string }
export interface GraphBranch { name: string; forkIndex: number; older: boolean; commits: GraphCommit[]; ahead: number; hasWorktree: boolean }
export interface Graph { main: GraphCommit[]; branches: GraphBranch[] }
export interface HealthItem { label: string; count: number; penalty: number }
export interface Health { score: number; items: HealthItem[] }

export interface Snapshot {
  path: string; name: string; defaultBranch: string; base: string; remoteUrl: string | null;
  currentBranch: string | null; lastFetchTs: number | null; now: number;
  worktrees: Worktree[]; branches: Branch[]; remoteBranches: RemoteBranch[]; stashes: Stash[];
  graph: Graph; health: Health;
}
export interface RepoRef { path: string; name: string; viaWorktree: boolean }

export interface Proc { pid: number; command: string; cwd: string; kind: "agent" | "editor" | "shell" | "other"; label: string }
export interface ClaudeLaunch { launched: boolean; reason: string | null; prompt: string }
export interface AskTurn { question: string; answer: string }
export interface AskAnswer { answer: string; sent: string }
export interface ActionResult { ok: boolean; message: string; undo: string | null }

export type CompareSource = "workingTree" | "committed";
export type FileState = "subject" | "identical" | "differs" | "missing" | "unreadable";
export type Tracking = "tracked" | "untracked" | "ignored" | "none";
export type Blocked = "binary" | "tooLarge" | "budget" | "ignored";
export interface FileVersion {
  worktree: string; name: string; state: FileState; tracking: Tracking; size: number | null;
  blob: string | null; text: string | null; blocked: Blocked | null; reason: string | null;
}
export interface Comparison { subject: string; path: string; source: CompareSource; versions: FileVersion[]; skippedWorktrees: number }
export interface FileList { files: string[]; truncated: boolean }
export interface Diff { text: string; truncated: boolean; changedLines: number }
export interface EditorStatus { open: boolean; diff: boolean }
export interface SimilarFile { worktree: string; path: string; similarity: number; exact: boolean }
export interface Similar { matches: SimilarFile[]; capped: boolean }
export interface CliCheck { ok: boolean; path: string | null; version: string | null; problem: string | null }
export interface McpStatus { claudeFound: boolean; registered: boolean; command: string | null; root: string | null; allowWrites: boolean }

export interface ResetWorktree {
  path: string;
  name: string;
  branch: string | null;
  head: string;
  ok: boolean;
  reasons: string[];
  rebuildable: string[];
  keep: string[];
  bytes: number;
}
/** The part of the core's branch and worktree evidence the UI shows. */
export interface Evidence { verdict: string; reasons: string[] }
/** One row of a scan, as handed to the agent review. */
export interface AgentItem { kind: "worktree" | "branch"; name: string; removable: boolean; verdict: string | null }
export interface ResetBranch { name: string; tip: string; ok: boolean; reason: string }
export interface ResetPlan { defaultBranch: string; defaultTip: string; worktrees: ResetWorktree[]; branches: ResetBranch[]; stashes: number }
export interface ResetTarget { id: string; commit: string }
export interface ResetReport { ok: boolean; done: string[]; skipped: string[]; undo: string[]; backup: string | null }
export interface AgentFound { kind: "claude" | "codex" | "grok"; path: string | null }
