// The slice of the CLI's JSON this extension reads. Kept deliberately small: the
// full shapes live in the app's src/lib/types.ts (the two should stay compatible).
export interface RepoRef { path: string; name: string; viaWorktree: boolean }

export interface Worktree {
  path: string; name: string; branch: string | null; isMain: boolean; missing: boolean;
  status: string; reasons: string[]; owner: { kind: string; hint: string };
  prunable?: string | null;
}
export interface Branch {
  name: string; status: string; action: string; rationale: string; isDefault: boolean; isCurrent?: boolean; worktree: string | null;
}
export interface Snapshot {
  path: string; name: string; defaultBranch: string;
  worktrees: Worktree[]; branches: Branch[]; health: { score: number };
}
