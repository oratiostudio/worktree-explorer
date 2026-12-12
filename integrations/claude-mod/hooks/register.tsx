import { atom, read, update } from 'claude-code'
import type { Register } from 'claude-code'

import type { Item, Model, Notice, Pending } from '../types'
import {
  MAX_ROWS,
  argvFor,
  canDeleteBranch,
  canRemoveWorktree,
  cleanupPlan,
  describeItem,
  safeArg,
  summarize,
  liveIn,
  parseAction,
  parseProcs,
  parseRepos,
  parseSnapshot,
  scoreColor,
  staleCount,
  statusColor,
  textOf,
} from './data'

const PANE = 'worktree-explorer'
const SERVER_KEY = 'worktree'

const EMPTY: Model = {
  status: 'idle',
  error: '',
  repos: [],
  selected: '',
  snap: null,
  procs: [],
  updatedAt: 0,
  pending: null,
  notice: null,
  acting: false,
}
const model = atom({ plugin: 'worktree-explorer', key: 'model' } as const, EMPTY, { shape: 'model-2' })

// Set from the mod's settings when the module loads. A reload (including a settings change) runs `register` again.
let cli = 'worktree-explorer-cli'


async function call($: any, tool: string, args: Record<string, unknown>): Promise<string> {
  const c = await $.mcp.connect(SERVER_KEY)
  if (!c.isConnected) throw new Error('the worktree server is not connected (check the CLI path in the mod settings)')
  const r = await $.mcp.call(c.server, tool, args)
  const text = textOf(r)
  if (r.isError) throw new Error(text || `${tool} failed`)
  return text
}

async function load($: any, wanted?: string): Promise<void> {
  const before: Model = await read($, model)
  if (before.status === 'loading') return
  await update($, model, m => ({ ...m, status: 'loading', error: '' }))
  try {
    const repos = parseRepos(await call($, 'list_repos', {}))
    const keep = wanted ?? before.selected
    const selected = repos.some(r => r.path === keep) ? keep : (repos[0]?.path ?? '')
    let snap = null
    let procs: Model['procs'] = []
    if (selected) {
      snap = parseSnapshot(await call($, 'repo_snapshot', { repo: selected }))
      try {
        procs = parseProcs(await call($, 'active_processes', { repo: selected }))
      } catch {
        procs = [] // no `lsof` (Windows): the badges are simply absent
      }
    }
    await update($, model, m => ({ ...m, status: 'ready', error: '', repos, selected, snap, procs, updatedAt: Date.now() }))
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err)
    await update($, model, m => ({ ...m, status: 'error', error: message.slice(0, 300) }))
  }
}

async function ask($: any, pending: Pending): Promise<void> {
  await update($, model, m => ({ ...m, pending, notice: null }))
}

async function cancel($: any): Promise<void> {
  await update($, model, m => ({ ...m, pending: null }))
}

async function dismiss($: any): Promise<void> {
  await update($, model, m => ({ ...m, notice: null }))
}

/** Runs the confirmed action(s) through the CLI. The CLI re-checks safety and is the only judge. */
async function confirm($: any): Promise<void> {
  const m: Model = await read($, model)
  const p = m.pending
  if (!p || m.acting) return
  await update($, model, x => ({ ...x, acting: true, pending: null }))
  const items: Item[] = p.kind === 'all' ? (p.items ?? []) : [{ kind: p.kind, target: p.target, label: p.label }]
  const results: { item: Item; notice: Notice }[] = []
  for (const item of items) {
    let notice: Notice = { ok: false, text: 'could not run the cleanup command', undo: '' }
    if (item.kind !== 'prune' && !safeArg(item.target)) {
      notice = { ok: false, text: 'skipped: unsafe name', undo: '' }
    } else {
      try {
        const r = await $.process.run(argvFor(cli, item.kind, p.repo, item.target), { timeoutMs: 120000 })
        notice = parseAction(r)
      } catch (err) {
        notice = { ok: false, text: (err instanceof Error ? err.message : String(err)).slice(0, 300), undo: '' }
      }
    }
    results.push({ item, notice })
  }
  const notice: Notice = items.length === 1 && results[0] ? results[0].notice : summarize(results)
  await update($, model, x => ({ ...x, acting: false, notice }))
  await load($)
}

export const register: Register = (on, options) => {
  const isCleanupOn = options.allow_cleanup === true
  if (typeof options.cli_path === 'string' && options.cli_path !== '') cli = options.cli_path

  on('session.start', async ($, e, next) => {
    await $.command.register({ name: 'worktrees', description: 'Show git repos, worktrees and branches in a pane' })
    return next(e)
  })

  on('command.run', { command: 'worktrees' }, async $ => {
    await $.ui.open({ id: PANE, title: 'Worktrees' })
    await load($) // fresh list every time the command runs
    return { text: isCleanupOn ? 'Worktree pane opened. Cleanup buttons are on; each asks first.' : 'Worktree pane opened. It is read-only; turn on cleanup in the mod settings.' }
  })

  on('ui.render', { component: 'Pane', requestId: PANE }, async ($, e) => {
    const { Box, Text, Button } = $.ui.resolve(e)
    const m: Model = await read($, model)
    const snap = m.snap
    const hiddenWt = snap ? Math.max(0, snap.worktrees.length - MAX_ROWS) : 0
    const hiddenBr = snap ? Math.max(0, snap.branches.length - MAX_ROWS) : 0
    const attention = snap ? snap.worktrees.filter(w => w.status !== 'SAFE').length : 0
    const liveCount = snap ? snap.worktrees.filter(w => liveIn(w.path, m.procs).length > 0).length : 0
    const stale = snap ? staleCount(snap) : 0
    const plan = snap ? cleanupPlan(snap, m.procs) : []
    const busy = m.acting || m.status === 'loading'

    const tile = (key: string, label: string, value: string, color?: string) => (
      <Box key={key} flexDirection="column" borderStyle="round" borderDimColor paddingX="sm" flexGrow={1}>
        <Text dimColor size="caption">{label}</Text>
        <Text weight="bold" size="heading" color={color}>{value}</Text>
      </Box>
    )

    const confirmBar = (key: string, p: Pending, question: string) => (
      <Box key={key} flexDirection="column" gap="xs">
        <Text color="red" size="footnote">{question}</Text>
        <Box gap="sm">
          <Button key={`${key}-no`} label="Cancel" onPress={() => cancel($)} />
          <Button key={`${key}-yes`} variant="primary" label={busy ? 'Working…' : 'Yes, do it'} onPress={() => confirm($)} />
        </Box>
      </Box>
    )

    const confirmAll = (p: Pending) => (
      <Box key="all" flexDirection="column" gap="xs" borderStyle="round" paddingX="sm" borderColor="red">
        <Text color="red" weight="bold" size="footnote">Do all {(p.items ?? []).length} of these?</Text>
        {(p.items ?? []).slice(0, 12).map(i => (
          <Text size="footnote">{describeItem(i)}</Text>
        ))}
        {(p.items ?? []).length > 12 && <Text dimColor size="footnote">+{(p.items ?? []).length - 12} more</Text>}
        <Text dimColor size="footnote">Each one is checked again first; anything unsafe is skipped and reported.</Text>
        <Box gap="sm">
          <Button key="all-no" label="Cancel" onPress={() => cancel($)} />
          <Button key="all-yes" variant="primary" label={busy ? 'Working…' : 'Yes, do all'} onPress={() => confirm($)} />
        </Box>
      </Box>
    )

    const isPending = (kind: Pending['kind'], target: string) => m.pending?.kind === kind && m.pending.target === target

    return (
      <Box flexDirection="column" gap="md" padding="sm">
        <Box justifyContent="space-between" alignItems="center">
          <Box gap="sm" alignItems="center">
            <Text weight="bold" size="heading">Worktree Explorer</Text>
            <Text dimColor size="caption">{isCleanupOn ? 'cleanup on' : 'read-only'}</Text>
          </Box>
          <Button key="refresh" label={m.status === 'loading' ? 'Loading…' : 'Refresh'} onPress={() => load($)} />
        </Box>

        {m.status === 'error' && <Text color="red">{m.error}</Text>}
        {m.status === 'idle' && <Text dimColor>Type /worktrees to load your repos.</Text>}

        {m.notice && (
          <Box key="notice" flexDirection="column" borderStyle="round" paddingX="sm" borderColor={m.notice.ok ? 'green' : 'red'}>
            <Text color={m.notice.ok ? 'green' : 'red'} weight="bold">{m.notice.ok ? 'Done' : 'Refused, nothing changed'}</Text>
            <Text size="footnote">{m.notice.text}</Text>
            {m.notice.undo !== '' && <Text dimColor size="footnote" mono>{m.notice.undo}</Text>}
            <Button key="dismiss" label="Dismiss" onPress={() => dismiss($)} />
          </Box>
        )}

        {m.repos.length > 0 && (
          <Box flexDirection="column" gap="xs">
            <Text dimColor size="caption">Repo ({m.repos.length})</Text>
            <Box flexWrap="wrap" gap="xs">
              {m.repos.map(r => (
                <Button key={`repo-${r.path}`} label={`${r.path === m.selected ? '● ' : ''}${r.name}`} onPress={() => load($, r.path)} />
              ))}
            </Box>
          </Box>
        )}

        {snap && (
          <Box flexDirection="column" gap="md">
            <Box gap="sm">
              {tile('score', 'Health', `${snap.score}/100`, scoreColor(snap.score))}
              {tile('wt', 'Worktrees', String(snap.worktrees.length))}
              {tile('attn', 'Need attention', String(attention), attention > 0 ? 'yellow' : undefined)}
              {tile('live', 'Live agents', String(liveCount), liveCount > 0 ? 'cyan' : undefined)}
            </Box>

            {isCleanupOn && plan.length > 1 && (
              m.pending?.kind === 'all'
                ? confirmAll(m.pending)
                : <Button key="all" variant="primary" label={`Clean up all (${plan.length})…`} onPress={() => ask($, { kind: 'all', repo: snap.path, target: '', label: 'all', items: plan })} />
            )}

            {isCleanupOn && stale > 0 && (
              <Box flexDirection="column" gap="xs">
                {isPending('prune', '')
                  ? confirmBar('prune', m.pending as Pending, `Prune ${stale} stale worktree record${stale === 1 ? '' : 's'}? Only records whose folder is gone are removed.`)
                  : <Button key="prune" label={`Prune ${stale} stale record${stale === 1 ? '' : 's'}…`} onPress={() => ask($, { kind: 'prune', repo: snap.path, target: '', label: 'prune' })} />}
              </Box>
            )}

            <Box flexDirection="column" gap="sm">
              <Text weight="bold">Worktrees <Text dimColor>{snap.worktrees.length}</Text></Text>
              {snap.worktrees.slice(0, MAX_ROWS).map(w => {
                const live = liveIn(w.path, m.procs)
                return (
                  <Box key={`wt-${w.path}`} flexDirection="column" gap="xs" borderStyle="round" borderDimColor paddingX="sm" paddingY="xs">
                    <Box gap="sm" flexWrap="wrap" alignItems="center">
                      <Text color={statusColor(w.status)} inverse weight="bold" size="caption"> {w.status} </Text>
                      {live.length > 0 && (
                        <Text color="cyan" inverse weight="bold" size="caption"> LIVE {live[0]?.label}{live.length > 1 ? ` +${live.length - 1}` : ''} </Text>
                      )}
                    </Box>
                    <Text weight="medium">{w.branch || w.name}</Text>
                    {w.reasons.slice(0, 2).map(r => (
                      <Text dimColor size="footnote">{r}</Text>
                    ))}
                    {isCleanupOn && canRemoveWorktree(w, m.procs) && (
                      isPending('worktree', w.path)
                        ? confirmBar(`rm-${w.path}`, m.pending as Pending, 'Remove this worktree? Safety checks run again first, and anything unsafe is refused.')
                        : <Button key={`rm-${w.path}`} label="Remove…" onPress={() => ask($, { kind: 'worktree', repo: snap.path, target: w.path, label: w.branch || w.name })} />
                    )}
                  </Box>
                )
              })}
              {hiddenWt > 0 && <Text dimColor>+{hiddenWt} more worktrees</Text>}
            </Box>

            <Box flexDirection="column" gap="xs">
              <Text weight="bold">Branches <Text dimColor>{snap.branches.length}</Text></Text>
              {snap.branches.slice(0, MAX_ROWS).map(b => (
                <Box key={`br-${b.name}`} flexDirection="column" gap="xs">
                  <Box gap="sm" alignItems="center" flexWrap="wrap">
                    <Text color={statusColor(b.status)} size="footnote">{b.status}</Text>
                    <Text>{b.name}</Text>
                    <Text dimColor size="footnote">{b.action}</Text>
                    {isCleanupOn && canDeleteBranch(b) && !isPending('branch', b.name) && (
                      <Button key={`del-${b.name}`} label="Delete…" onPress={() => ask($, { kind: 'branch', repo: snap.path, target: b.name, label: b.name })} />
                    )}
                  </Box>
                  {isPending('branch', b.name) && confirmBar(`del-${b.name}`, m.pending as Pending, `Delete branch ${b.name}? Its work is checked again first; an undo command is shown after.`)}
                </Box>
              ))}
              {hiddenBr > 0 && <Text dimColor>+{hiddenBr} more branches</Text>}
              {snap.remoteOnly > 0 && (
                <Text dimColor size="footnote">{snap.remoteOnly} remote-only {snap.remoteOnly === 1 ? 'branch' : 'branches'}, not on this machine</Text>
              )}
            </Box>
          </Box>
        )}

        <Text dimColor size="footnote">Updated {m.updatedAt ? new Date(m.updatedAt).toLocaleTimeString() : 'never'} · {m.repos.length} repos · {m.status}</Text>
        <Text dimColor size="footnote">Diagrams: open the Worktree Explorer app.</Text>
      </Box>
    )
  })
}
