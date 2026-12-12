import { expect, test } from 'claude-code/testing'

import {
  argvFor,
  canDeleteBranch,
  canRemoveWorktree,
  cleanupPlan,
  describeItem,
  summarize,
  isAbsolute,
  liveIn,
  parseAction,
  parseProcs,
  parseRepos,
  parseSnapshot,
  safeArg,
  scoreColor,
  staleCount,
  statusColor,
} from './data'

test('repo and snapshot text is reduced to what the pane draws', async () => {
  expect(parseRepos(JSON.stringify([{ path: '/r/a', name: 'a', extra: 1 }, { name: 'no-path' }]))).toEqual([{ path: '/r/a', name: 'a' }])

  const snap = parseSnapshot(
    JSON.stringify({
      name: 'a',
      path: '/r/a',
      defaultBranch: 'main',
      health: { score: 63, items: [{ label: 'Abandoned worktrees', count: 1 }, { label: 'None', count: 0 }] },
      worktrees: [{ path: '/r/a', name: 'a', branch: 'main', status: 'SAFE', reasons: ['clean'], isMain: true, secret: 'x' }],
      branches: [{ name: 'f', status: 'merged', action: 'Delete', aheadMain: 0 }],
      remoteBranches: [{}, {}],
      graph: { huge: true },
    }),
  )
  expect(snap.score).toBe(63)
  expect(snap.issues).toEqual([{ label: 'Abandoned worktrees', count: 1 }])
  expect(snap.worktrees[0]).toEqual({ path: '/r/a', name: 'a', branch: 'main', status: 'SAFE', reasons: ['clean'], isMain: true, isStale: false })
  expect(snap.remoteOnly).toBe(2)
  expect(Object.keys(snap)).not.toContain('graph')
})

test('hostile or malformed values become empty, never code', async () => {
  const snap = parseSnapshot(JSON.stringify({ worktrees: [{ branch: { $: 1 }, reasons: [1, '<b>x</b>'], status: 5 }], health: 'bad' }))
  expect(snap.worktrees[0]).toMatchObject({ branch: '', status: '', reasons: ['<b>x</b>'] })
  expect(snap.score).toBe(0)
  expect(() => parseRepos('not json')).toThrow()
})

test('a process counts for a worktree only when it is inside it', async () => {
  const procs = parseProcs(
    JSON.stringify([
      { pid: 1, cwd: '/r/a/wt', kind: 'agent', label: 'Claude Code' },
      { pid: 2, cwd: '/r/a/wt-other', kind: 'shell', command: 'zsh' },
      { pid: 3, cwd: '/r/a/wt/sub', kind: 'editor', label: 'Vim' },
    ]),
  )
  expect(liveIn('/r/a/wt', procs).map(p => p.pid)).toEqual([1, 3])
  expect(liveIn('/r/a/wt/', procs).map(p => p.pid)).toEqual([1, 3])
  expect(procs[1]?.label).toBe('zsh')
})

test('colors', async () => {
  expect(statusColor('SAFE')).toBe('green')
  expect(statusColor('NEEDS PUSH')).toBe('yellow')
  expect(statusColor('ABANDONED')).toBe('red')
  expect(scoreColor(90)).toBe('green')
  expect(scoreColor(63)).toBe('yellow')
  expect(scoreColor(10)).toBe('red')
})

const wt = (o: object) => ({ path: '/r/a/wt', name: 'wt', branch: 'f', status: 'SAFE', reasons: [], isMain: false, isStale: false, ...o })
const br = (o: object) => ({ name: 'f', status: 'merged', action: 'Delete', aheadMain: 0, isDefault: false, isCurrent: false, hasWorktree: false, ...o })

test('only plausible worktrees and branches get a cleanup button', async () => {
  expect(canRemoveWorktree(wt({}), [])).toBe(true)
  expect(canRemoveWorktree(wt({ status: 'NEEDS PUSH' }), [])).toBe(false)
  expect(canRemoveWorktree(wt({ isMain: true }), [])).toBe(false)
  expect(canRemoveWorktree(wt({ isStale: true }), [])).toBe(false)
  expect(canRemoveWorktree(wt({ path: 'relative/wt' }), [])).toBe(false)
  expect(canRemoveWorktree(wt({ path: '/r/-x' }), [])).toBe(true)
  expect(canRemoveWorktree(wt({}), [{ pid: 1, cwd: '/r/a/wt', kind: 'agent', label: 'Claude Code' }])).toBe(false)

  expect(canDeleteBranch(br({}))).toBe(true)
  expect(canDeleteBranch(br({ action: 'Keep' }))).toBe(false)
  expect(canDeleteBranch(br({ isDefault: true }))).toBe(false)
  expect(canDeleteBranch(br({ isCurrent: true }))).toBe(false)
  expect(canDeleteBranch(br({ hasWorktree: true }))).toBe(false)
  expect(canDeleteBranch(br({ name: '--force' }))).toBe(false)
})

test('arguments that could be read as options or hide a second line are refused', async () => {
  expect(safeArg('feature/x')).toBe(true)
  for (const bad of ['', '-d', '--yes', 'a\nb', 'a\0b']) expect(safeArg(bad)).toBe(false)
  expect(isAbsolute('/r/a')).toBe(true)
  expect(isAbsolute('C:\\r\\a')).toBe(true)
  expect(isAbsolute('r/a')).toBe(false)
})

test('the CLI is run by argument vector, never a shell string', async () => {
  expect(argvFor('cli', 'worktree', '/r/a', '/r/a/wt')).toEqual(['cli', 'remove-worktree', '/r/a', '/r/a/wt', '--yes', '--json'])
  expect(argvFor('cli', 'branch', '/r/a', 'f')).toEqual(['cli', 'delete-branch', '/r/a', 'f', '--yes', '--json'])
  expect(argvFor('cli', 'prune', '/r/a', '')).toEqual(['cli', 'prune', '/r/a', '--yes', '--json'])
})

test('a refusal is shown as a refusal, even with output on stdout', async () => {
  expect(parseAction({ exitCode: 0, stdout: '{"ok":true,"message":"removed","undo":"git branch x abc"}', stderr: '' })).toEqual({ ok: true, text: 'removed', undo: 'git branch x abc' })
  expect(parseAction({ exitCode: 1, stdout: '{"ok":false,"message":"refusing: dirty","undo":null}', stderr: 'error: refused' })).toEqual({ ok: false, text: 'refusing: dirty', undo: '' })
  // exit code 1 wins over a stdout that claims ok
  expect(parseAction({ exitCode: 1, stdout: '{"ok":true,"message":"x"}', stderr: '' }).ok).toBe(false)
  expect(parseAction({ exitCode: 1, stdout: '', stderr: 'error: not a git repo' })).toEqual({ ok: false, text: 'error: not a git repo', undo: '' })
  expect(staleCount({ worktrees: [wt({}), wt({ isStale: true })] } as never)).toBe(1)
})

test('the clean-up-all plan holds only what the buttons would offer, in a safe order', async () => {
  const snap = {
    worktrees: [
      wt({ path: '/r/a/one', branch: 'one' }),
      wt({ path: '/r/a/busy', branch: 'busy' }),
      wt({ path: '/r/a/dirty', branch: 'dirty', status: 'NEEDS COMMIT' }),
      wt({ path: '/r/a/gone', branch: 'gone', isStale: true, status: 'ABANDONED' }),
    ],
    branches: [br({ name: 'old' }), br({ name: 'main', isDefault: true }), br({ name: 'kept', action: 'Keep' })],
  } as never
  const procs = [{ pid: 1, cwd: '/r/a/busy', kind: 'agent', label: 'Claude Code' }]
  const plan = cleanupPlan(snap, procs)
  expect(plan.map(describeItem)).toEqual(['Remove worktree one', 'Prune 1 stale record', 'Delete branch old'])
  expect(cleanupPlan({ worktrees: [], branches: [] } as never, [])).toEqual([])
})

test('a run of several items is summarized with the reasons for each refusal', async () => {
  const ok = { ok: true, text: 'removed', undo: '' }
  const del = { ok: true, text: 'deleted branch x', undo: 'git branch x abc' }
  const no = { ok: false, text: 'refusing: ignored files', undo: '' }
  const item = (label: string) => ({ kind: 'worktree' as const, target: '/r/' + label, label })
  expect(summarize([{ item: item('a'), notice: ok }, { item: item('b'), notice: del }])).toEqual({
    ok: true,
    text: '2 of 2 done.',
    undo: 'git branch x abc',
  })
  const mixed = summarize([{ item: item('a'), notice: ok }, { item: item('has-env'), notice: no }])
  expect(mixed.ok).toBe(false)
  expect(mixed.text).toBe('1 of 2 done. Refused: has-env (refusing: ignored files)')
})
