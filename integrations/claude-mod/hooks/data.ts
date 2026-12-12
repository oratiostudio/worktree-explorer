import type { BranchRow, Item, Notice, Pending, ProcRow, RepoRef, SnapLite, WorktreeRow } from '../types'

export const MAX_ROWS = 25

type McpResult = { content: { type: string; text?: string }[]; isError: boolean }

export function textOf(r: McpResult): string {
  const first = r.content[0]
  return first && first.type === 'text' && typeof first.text === 'string' ? first.text : ''
}

// Repo text is untrusted. Control characters (terminal escapes) and bidi overrides (which can make a
// confirmation read differently from what it acts on) are dropped, and length is capped.
const HOSTILE = /[\u0000-\u001f\u007f-\u009f\u200e\u200f\u202a-\u202e\u2066-\u2069]/g
export const MAX_TEXT = 300
export const clean = (v: string): string => v.replace(HOSTILE, '').slice(0, MAX_TEXT)
const str = (v: unknown): string => (typeof v === 'string' ? clean(v) : '')
const num = (v: unknown): number => (typeof v === 'number' && Number.isFinite(v) ? v : 0)
const arr = (v: unknown): unknown[] => (Array.isArray(v) ? v : [])
const rec = (v: unknown): Record<string, unknown> => (v && typeof v === 'object' ? (v as Record<string, unknown>) : {})

export function parseRepos(text: string): RepoRef[] {
  return arr(JSON.parse(text))
    .map(rec)
    .map(r => ({ path: str(r.path), name: str(r.name) }))
    .filter(r => r.path !== '')
}

/** Keeps only what the pane draws. Repo text (branch names, commit subjects) is untrusted: it is shown, never acted on. */
export function parseSnapshot(text: string): SnapLite {
  const s = rec(JSON.parse(text))
  const health = rec(s.health)
  const worktrees: WorktreeRow[] = arr(s.worktrees).map(rec).map(w => ({
    path: str(w.path),
    name: str(w.name),
    branch: str(w.branch),
    status: str(w.status),
    reasons: arr(w.reasons).map(str).filter(Boolean),
    isMain: w.isMain === true,
    isStale: w.missing === true || (w.prunable !== null && w.prunable !== undefined),
  }))
  const branches: BranchRow[] = arr(s.branches).map(rec).map(b => ({
    name: str(b.name),
    status: str(b.status),
    action: str(b.action),
    aheadMain: num(b.aheadMain),
    isDefault: b.isDefault === true,
    isCurrent: b.isCurrent === true,
    hasWorktree: typeof b.worktree === 'string' && b.worktree !== '',
  }))
  return {
    name: str(s.name),
    path: str(s.path),
    defaultBranch: str(s.defaultBranch),
    score: num(health.score),
    issues: arr(health.items).map(rec).map(i => ({ label: str(i.label), count: num(i.count) })).filter(i => i.count > 0),
    worktrees,
    branches,
    remoteOnly: arr(s.remoteBranches).length,
  }
}

export function parseProcs(text: string): ProcRow[] {
  return arr(JSON.parse(text)).map(rec).map(p => ({
    pid: num(p.pid),
    cwd: str(p.cwd),
    kind: str(p.kind),
    label: str(p.label) || str(p.command),
  }))
}

/** Live processes whose working directory is inside the worktree. */
export function liveIn(worktreePath: string, procs: ProcRow[]): ProcRow[] {
  const root = worktreePath.replace(/\/+$/, '')
  return procs.filter(p => p.cwd === root || p.cwd.startsWith(root + '/'))
}

export function statusColor(status: string): string {
  switch (status) {
    case 'SAFE':
    case 'merged':
      return 'green'
    case 'NEEDS COMMIT':
    case 'NEEDS PUSH':
    case 'NEEDS MERGE':
    case 'ahead':
    case 'diverged':
      return 'yellow'
    case 'CONFLICTED':
    case 'ABANDONED':
    case 'gone':
    case 'abandoned':
      return 'red'
    default:
      return 'gray'
  }
}

export function scoreColor(score: number): string {
  return score >= 80 ? 'green' : score >= 50 ? 'yellow' : 'red'
}

// ------------------------------------------------------------------ cleanup ----
// The pane only *offers* an action for plausible candidates. The CLI (worktree-core) re-checks
// everything when it runs and is the only thing that decides.

/** An argument safe to hand to the CLI: no option lookalikes, no NUL, no newline. */
export function safeArg(s: string): boolean {
  return s !== '' && !s.startsWith('-') && !/[\0\n\r]/.test(s)
}

export function isAbsolute(p: string): boolean {
  return p.startsWith('/') || /^[A-Za-z]:[\\/]/.test(p)
}

export function canRemoveWorktree(w: WorktreeRow, procs: ProcRow[]): boolean {
  return w.status === 'SAFE' && !w.isMain && !w.isStale && liveIn(w.path, procs).length === 0 && isAbsolute(w.path) && safeArg(w.path)
}

export function canDeleteBranch(b: BranchRow): boolean {
  return b.action === 'Delete' && !b.isDefault && !b.isCurrent && !b.hasWorktree && safeArg(b.name)
}

export function staleCount(snap: SnapLite): number {
  return snap.worktrees.filter(w => w.isStale).length
}

/** What the CLI printed for a changing command (`--json` on stdout; a refusal exits 1). */
export function parseAction(r: { exitCode: number; stdout: string; stderr: string }): Notice {
  try {
    const v = rec(JSON.parse(r.stdout))
    if (typeof v.message === 'string') {
      return { ok: v.ok === true && r.exitCode === 0, text: v.message.slice(0, 400), undo: str(v.undo).slice(0, 400) }
    }
  } catch {
    // fall through to stderr
  }
  const text = (r.stderr.trim() || r.stdout.trim() || `exit code ${r.exitCode}`).slice(0, 400)
  return { ok: false, text, undo: '' }
}

export function argvFor(cli: string, kind: 'worktree' | 'branch' | 'prune', repo: string, target: string): string[] {
  if (kind === 'worktree') return [cli, 'remove-worktree', repo, target, '--yes', '--json']
  if (kind === 'branch') return [cli, 'delete-branch', repo, target, '--yes', '--json']
  return [cli, 'prune', repo, '--yes', '--json']
}

/** Everything the pane would offer one by one, as one list: worktrees first, then stale records, then branches. */
export function cleanupPlan(snap: SnapLite, procs: ProcRow[], procsOk = true): Item[] {
  const items: Item[] = []
  for (const w of snap.worktrees) {
    // Without process detection nothing can be shown to be idle, so no worktree is offered.
    if (procsOk && canRemoveWorktree(w, procs)) items.push({ kind: 'worktree', target: w.path, label: w.branch || w.name })
  }
  const stale = staleCount(snap)
  if (stale > 0) items.push({ kind: 'prune', target: '', label: `${stale} stale record${stale === 1 ? '' : 's'}` })
  for (const br of snap.branches) {
    if (canDeleteBranch(br)) items.push({ kind: 'branch', target: br.name, label: br.name })
  }
  return items
}

export function describeItem(i: Item): string {
  if (i.kind === 'worktree') return `Remove worktree ${i.label}`
  if (i.kind === 'branch') return `Delete branch ${i.label}`
  return `Prune ${i.label}`
}

/** One notice for a run of several items: how many went through, and why the others were refused. */
export function summarize(results: { item: Item; notice: Notice }[]): Notice {
  const done = results.filter(r => r.notice.ok)
  const refused = results.filter(r => !r.notice.ok)
  let text = `${done.length} of ${results.length} done.`
  if (refused.length > 0) text += ` Refused: ${refused.map(r => `${r.item.label} (${r.notice.text})`).join('; ')}`
  const undo = done.map(r => r.notice.undo).filter(u => u !== '').join('\n')
  return { ok: refused.length === 0, text: text.slice(0, 900), undo: undo.slice(0, 1200) }
}

/**
 * What of a confirmed action may still run: only items that are in the plan for the repo and snapshot
 * on screen right now. Returns null when anything the user agreed to has changed or is gone, so the
 * caller refuses the whole run instead of acting on something that was not shown.
 */
export function stillValid(p: Pending, snap: SnapLite | null, procs: ProcRow[], procsOk: boolean): Item[] | null {
  if (!snap || p.repo === '' || p.repo !== snap.path || !safeArg(p.repo) || !isAbsolute(p.repo)) return null
  const want: Item[] = p.kind === 'all' ? (p.items ?? []) : [{ kind: p.kind, target: p.target, label: p.label }]
  if (want.length === 0) return null
  const plan = cleanupPlan(snap, procs, procsOk)
  return want.every(i => plan.some(q => q.kind === i.kind && q.target === i.target)) ? want : null
}

/** A CLI setting we will run: an absolute path, or a bare program name looked up on PATH. Nothing relative. */
export function cliOk(v: string): boolean {
  return v !== '' && safeArg(v) && (isAbsolute(v) || /^[A-Za-z0-9._-]+$/.test(v))
}
