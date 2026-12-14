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
  cliOk,
  safeArg,
  stillValid,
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
import { CLI_VERSION, installCli } from './install'

const PANE = 'worktree-explorer'
const SERVER_KEY = 'worktree'

const EMPTY: Model = {
  status: 'idle',
  error: '',
  repos: [],
  selected: '',
  snap: null,
  procs: [],
  procsOk: true,
  updatedAt: 0,
  pending: null,
  notice: null,
  acting: false,
}
const model = atom({ plugin: 'worktree-explorer', key: 'model' } as const, EMPTY, { shape: 'model-3' })

// Set from the mod's settings when the module loads. A reload (including a settings change) runs `register` again.
let cli = 'worktree-explorer-cli'
let cleanupOn = false
let cliUsable = true
// Module variables start over on a reload, which is the point: they never outlive a stuck run.
let generation = 0
let inFlight = false

const CALL_TIMEOUT_MS = 60000

function withTimeout<T>(p: Promise<T>, what: string): Promise<T> {
  return new Promise((resolve, reject) => {
    const t = setTimeout(() => reject(new Error(`${what} timed out`)), CALL_TIMEOUT_MS)
    p.then(
      v => {
        clearTimeout(t)
        resolve(v)
      },
      err => {
        clearTimeout(t)
        reject(err)
      },
    )
  })
}

async function call($: any, tool: string, args: Record<string, unknown>): Promise<string> {
  const c = await withTimeout($.mcp.connect(SERVER_KEY), 'connecting to the worktree server')
  if (!c.isConnected) throw new Error('the worktree server is not connected (check the CLI path in the mod settings, or run /worktrees-install)')
  const r = await withTimeout($.mcp.call(c.server, tool, args), tool)
  const text = textOf(r)
  if (r.isError) throw new Error(text || `${tool} failed`)
  if (text.includes('[truncated:')) throw new Error('this repo is too large to show here; use the desktop app')
  return text
}

/** The newest load wins: an older one that finishes late must not overwrite it. */
async function load($: any, wanted?: string): Promise<void> {
  const mine = ++generation
  const before: Model = await read($, model)
  await update($, model, m => ({ ...m, status: 'loading', error: '' }))
  try {
    const repos = parseRepos(await call($, 'list_repos', {}))
    const keep = wanted ?? before.selected
    const selected = repos.some(r => r.path === keep) ? keep : (repos[0]?.path ?? '')
    let snap = null
    let procs: Model['procs'] = []
    let procsOk = true
    if (selected) {
      snap = parseSnapshot(await call($, 'repo_snapshot', { repo: selected }))
      try {
        procs = parseProcs(await call($, 'active_processes', { repo: selected }))
      } catch {
        procsOk = false // no `lsof`, or it failed: do not claim "0 live agents" or offer removals
      }
    }
    if (mine !== generation) return
    // A new snapshot invalidates anything the user was asked to confirm on the old one.
    await update($, model, m => ({ ...m, status: 'ready', error: '', repos, selected, snap, procs, procsOk, pending: null, updatedAt: Date.now() }))
  } catch (err) {
    if (mine !== generation) return
    const message = err instanceof Error ? err.message : String(err)
    await update($, model, m => ({ ...m, status: 'error', error: message.slice(0, 300), pending: null }))
  }
}

async function ask($: any, pending: Pending): Promise<void> {
  if (!cleanupOn) return
  await update($, model, m => (m.acting || m.status === 'loading' ? m : { ...m, pending, notice: null }))
}

async function cancel($: any): Promise<void> {
  await update($, model, m => ({ ...m, pending: null }))
}

async function dismiss($: any): Promise<void> {
  await update($, model, m => ({ ...m, notice: null }))
}

/** After a reload nothing is running, whatever the stored state says. */
async function settle($: any): Promise<void> {
  await update($, model, m => ({ ...m, acting: false, pending: null, status: m.status === 'loading' ? 'idle' : m.status }))
}

/** Runs the confirmed action(s) through the CLI. The CLI re-checks safety and is the only judge. */
async function confirm($: any): Promise<void> {
  if (!cleanupOn || !cliUsable || inFlight) return
  inFlight = true // set before the first await: a second press in the same instant stops here
  try {
    let claimed: Pending | null = null
    await update($, model, x => {
      if (x.acting || !x.pending) return x
      claimed = x.pending
      return { ...x, acting: true, pending: null }
    })
    const p = claimed as Pending | null
    if (!p) return
    // Only what is on screen right now, for the repo on screen, may run.
    const m: Model = await read($, model)
    const items = stillValid(p, m.snap, m.procs, m.procsOk)
    if (!items) {
      await update($, model, x => ({ ...x, acting: false, notice: { ok: false, text: 'The list changed since you were asked. Nothing was run; look again and retry.', undo: '' } }))
      return
    }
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
  } catch {
    await settle($)
  } finally {
    inFlight = false
    // Never leave the pane stuck "working", even if a write above threw.
    await update($, model, x => (x.acting ? { ...x, acting: false } : x)).catch(() => undefined)
  }
}

export const register: Register = (on, options) => {
  const isCleanupOn = options.allow_cleanup === true
  cleanupOn = isCleanupOn
  if (typeof options.cli_path === 'string' && options.cli_path !== '') cli = options.cli_path
  // The setting is a program that runs with your privileges: an absolute path or a plain name, never a relative path.
  cliUsable = cliOk(cli)

  on('session.start', async ($, e, next) => {
    await $.command.register({ name: 'worktrees', description: 'Show git repos, worktrees and branches in a pane' })
    await $.command.register({ name: 'worktrees-install', description: `Download worktree-explorer-cli v${CLI_VERSION} from its GitHub release, checked against a pinned checksum` })
    await settle($)
    return next(e)
  })

  on('command.run', { command: 'worktrees' }, async $ => {
    await $.ui.open({ id: PANE, title: 'Worktrees' })
    if (!inFlight) await settle($)
    await load($) // fresh list every time the command runs
    return { text: isCleanupOn ? 'Worktree pane opened. Cleanup buttons are on; each asks first.' : 'Worktree pane opened. It is read-only; turn on cleanup in the mod settings.' }
  })

  on('command.run', { command: 'worktrees-install' }, async $ => {
    try {
      const r = await installCli($, $.plugin.root)
      if ('error' in r) return { text: r.error }
      return {
        text: `Installed worktree-explorer-cli ${CLI_VERSION} at:\n${r.path}\n\nSet “Path to worktree-explorer-cli” in this mod's settings to that path, then run /reload-plugins and /worktrees.`,
      }
    } catch (err) {
      return { text: `Could not install worktree-explorer-cli: ${err instanceof Error ? err.message : String(err)}` }
    }
  })

  on('ui.render', { component: 'Pane', requestId: PANE }, async ($, e) => {
    const { Box, Text, Button } = $.ui.resolve(e)
    const m: Model = await read($, model)
    const snap = m.snap
    const hiddenWt = snap ? Math.max(0, snap.worktrees.length - MAX_ROWS) : 0
    const hiddenBr = snap ? Math.max(0, snap.branches.length - MAX_ROWS) : 0
    const attention = snap ? snap.worktrees.filter(w => w.status !== 'SAFE').length : 0
    const liveCount = snap && m.procsOk ? snap.worktrees.filter(w => liveIn(w.path, m.procs).length > 0).length : 0
    const stale = snap ? staleCount(snap) : 0
    const plan = snap ? cleanupPlan(snap, m.procs, m.procsOk) : []
    const canAct = isCleanupOn && cliUsable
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
        <Text color="red" weight="bold" size="footnote">Do all {(p.items ?? []).length} of these in {snap?.name}?</Text>
        {(p.items ?? []).slice(0, 40).map(i => (
          <Text size="footnote">{describeItem(i)}</Text>
        ))}
        {(p.items ?? []).length > 40 && <Text dimColor size="footnote">+{(p.items ?? []).length - 40} more</Text>}
        <Text dimColor size="footnote">Each one is checked again first; anything unsafe is skipped and reported.</Text>
        <Box gap="sm">
          <Button key="all-no" label="Cancel" onPress={() => cancel($)} />
          <Button key="all-yes" variant="primary" label={busy ? 'Working…' : 'Yes, do all'} onPress={() => confirm($)} />
        </Box>
      </Box>
    )

    const isPending = (kind: Pending['kind'], target: string) =>
      m.pending?.kind === kind && m.pending.target === target && m.pending.repo === snap?.path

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
        {isCleanupOn && !cliUsable && <Text color="red" size="footnote">Cleanup is off: the CLI path setting must be an absolute path or a plain program name.</Text>}
        {snap && !m.procsOk && <Text color="yellow" size="footnote">Agent detection is unavailable here (it needs lsof), so worktree removal is not offered.</Text>}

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
              {tile('live', 'Live agents', m.procsOk ? String(liveCount) : 'n/a', liveCount > 0 ? 'cyan' : undefined)}
            </Box>

            {canAct && plan.length > 1 && (
              m.pending?.kind === 'all' && m.pending.repo === snap.path
                ? confirmAll(m.pending)
                : <Button key="all" variant="primary" label={`Clean up all (${plan.length})…`} onPress={() => ask($, { kind: 'all', repo: snap.path, target: '', label: 'all', items: plan })} />
            )}

            {canAct && stale > 0 && (
              <Box flexDirection="column" gap="xs">
                {isPending('prune', '')
                  ? confirmBar('prune', m.pending as Pending, `Prune ${stale} stale worktree record${stale === 1 ? '' : 's'} in ${snap.name}? Only records whose folder is gone are removed.`)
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
                    {canAct && m.procsOk && canRemoveWorktree(w, m.procs) && (
                      isPending('worktree', w.path)
                        ? confirmBar(`rm-${w.path}`, m.pending as Pending, `Remove this worktree from ${snap.name}? Safety checks run again first, and anything unsafe is refused.`)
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
                    {canAct && canDeleteBranch(b) && !isPending('branch', b.name) && (
                      <Button key={`del-${b.name}`} label="Delete…" onPress={() => ask($, { kind: 'branch', repo: snap.path, target: b.name, label: b.name })} />
                    )}
                  </Box>
                  {isPending('branch', b.name) && confirmBar(`del-${b.name}`, m.pending as Pending, `Delete branch ${b.name} in ${snap.name}? Its work is checked again first; an undo command is shown after.`)}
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
