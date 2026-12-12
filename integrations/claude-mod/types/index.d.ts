export type RepoRef = { path: string; name: string }
export type WorktreeRow = {
  path: string
  name: string
  branch: string
  status: string
  reasons: string[]
  isMain: boolean
  isStale: boolean
}
export type BranchRow = {
  name: string
  status: string
  action: string
  aheadMain: number
  isDefault: boolean
  isCurrent: boolean
  hasWorktree: boolean
}
export type ProcRow = { pid: number; cwd: string; kind: string; label: string }
export type SnapLite = {
  name: string
  path: string
  defaultBranch: string
  score: number
  issues: { label: string; count: number }[]
  worktrees: WorktreeRow[]
  branches: BranchRow[]
  remoteOnly: number
}
export type Item = { kind: 'worktree' | 'branch' | 'prune'; target: string; label: string }
export type Pending = { kind: 'worktree' | 'branch' | 'prune' | 'all'; repo: string; target: string; label: string; items?: Item[] }
export type Notice = { ok: boolean; text: string; undo: string }
export type Model = {
  status: 'idle' | 'loading' | 'ready' | 'error'
  error: string
  repos: RepoRef[]
  selected: string
  snap: SnapLite | null
  procs: ProcRow[]
  /** false when process detection failed (no `lsof`): nothing can be called safe from the pane then. */
  procsOk: boolean
  updatedAt: number
  pending: Pending | null
  notice: Notice | null
  acting: boolean
}

declare module 'claude-code' {
  interface PluginState {
    'worktree-explorer': { model: Shaped<Model> }
  }
}
