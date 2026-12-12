import { expect, test } from 'claude-code/testing'

const PANE = {
  plugin: 'worktree-explorer',
  component: 'Pane',
  requestId: 'worktree-explorer',
  props: { title: 'Worktrees', isFocused: false, bodyColumns: 40, placement: 'dock', scroll: { offset: 0, bodyRows: 20 }, view: {} },
} as const

const MODEL = {
  status: 'ready',
  error: '',
  repos: [{ path: '/r/a', name: 'a' }],
  selected: '/r/a',
  snap: {
    name: 'a',
    path: '/r/a',
    defaultBranch: 'main',
    score: 63,
    issues: [],
    worktrees: [
      { path: '/r/a/wt', name: 'wt', branch: 'feat', status: 'NEEDS PUSH', reasons: ['1 commit not pushed'], isMain: false, isStale: false },
      { path: '/r/a/safe', name: 'safe', branch: 'done', status: 'SAFE', reasons: ['merged'], isMain: false, isStale: false },
      { path: '/r/a/busy', name: 'busy', branch: 'busy', status: 'SAFE', reasons: [], isMain: false, isStale: false },
    ],
    branches: [
      { name: 'old', status: 'merged', action: 'Delete', aheadMain: 0, isDefault: false, isCurrent: false, hasWorktree: false },
      { name: 'main', status: 'default', action: 'Keep', aheadMain: 0, isDefault: true, isCurrent: true, hasWorktree: true },
    ],
    remoteOnly: 0,
  },
  procs: [
    { pid: 1, cwd: '/r/a/wt', kind: 'agent', label: 'Claude Code' },
    { pid: 2, cwd: '/r/a/busy', kind: 'agent', label: 'Claude Code' },
  ],
  procsOk: true,
  updatedAt: 1,
  pending: null,
  notice: null,
  acting: false,
}

const stored = (m: object) => ({ value: { value: { shape: 'model-3', value: m }, version: 1 } })

test('the pane shows status, reason and a live badge on desktop and the terminal', { options: { allow_cleanup: true } }, async ($, on) => {
  on('state.get', () => ({ value: { value: { shape: 'model-3', value: MODEL }, version: 1 } }))
  for (const surface of ['terminal', 'desktop'] as const) {
    const ui = await $.ui.mount({ ...PANE, surface })
    expect(await ui.find({ type: 'Text', text: /NEEDS PUSH/ })).toBeTruthy()
    expect(await ui.find({ type: 'Text', text: /1 commit not pushed/ })).toBeTruthy()
    expect(await ui.find({ type: 'Text', text: /LIVE Claude Code/ })).toBeTruthy()
    await ui.unmount()
  }
})

test('an error is shown instead of a blank pane', async ($, on) => {
  on('state.get', () => stored({ ...MODEL, status: 'error', error: 'server not connected', snap: null }))
  const ui = await $.ui.mount({ ...PANE, surface: 'desktop' })
  expect(await ui.find({ type: 'Text', text: /server not connected/ })).toBeTruthy()
  await ui.unmount()
})

test('with cleanup off: no cleanup buttons anywhere', { options: { allow_cleanup: false } }, async ($, on) => {
  on('state.get', () => stored(MODEL))
  const ui = await $.ui.mount({ ...PANE, surface: 'desktop' })
  expect(await ui.find({ key: 'rm-/r/a/safe' })).toBeFalsy()
  expect(await ui.find({ key: 'del-old' })).toBeFalsy()
  expect(await ui.find({ type: 'Text', text: /read-only/ })).toBeTruthy()
  await ui.unmount()
})

test('with cleanup on, only a SAFE worktree with nothing running in it gets Remove', { options: { allow_cleanup: true } }, async ($, on) => {
  on('state.get', () => stored(MODEL))
  for (const surface of ['terminal', 'desktop'] as const) {
    const ui = await $.ui.mount({ ...PANE, surface })
    expect(await ui.find({ key: 'rm-/r/a/safe' })).toBeTruthy()
    expect(await ui.find({ key: 'rm-/r/a/wt' })).toBeFalsy() // needs push
    expect(await ui.find({ key: 'rm-/r/a/busy' })).toBeFalsy() // live agent
    expect(await ui.find({ key: 'del-old' })).toBeTruthy()
    expect(await ui.find({ key: 'del-main' })).toBeFalsy() // default branch
    await ui.unmount()
  }
})

test('Yes runs the CLI by argument vector, and a refusal is reported as one', { options: { allow_cleanup: true, cli_path: '/bin/cli' } }, async ($, on) => {
  const runs: (readonly string[])[] = []
  // A small stateful store: the pane writes the state back, which needs real versions.
  let store: unknown = { shape: 'model-3', value: { ...MODEL, pending: { kind: 'worktree', repo: '/r/a', target: '/r/a/safe', label: 'done' } } }
  let version = 1
  on('state.get', () => ({ value: { value: store, version } }))
  on('state.set', (_, e) => {
    const w = e as { value: unknown; ifVersion?: number }
    if (w.ifVersion !== undefined && w.ifVersion !== version) return { value: { isSet: false, version } }
    store = w.value
    version += 1
    return { value: { isSet: true, version } }
  })
  on('process.run', (_, e) => {
    runs.push(e.argv)
    return { value: { exitCode: 1, stdout: '{"ok":false,"message":"refusing: still in use","undo":null}', stderr: 'error: refused' } }
  })
  on('mcp.connect', () => ({ value: { isConnected: true, server: 's' } }))
  on('mcp.call', () => ({ value: { content: [{ type: 'text', text: '[]' }], isError: false } }))

  const ui = await $.ui.mount({ ...PANE, surface: 'desktop' })
  expect(await ui.find({ key: 'rm-/r/a/safe-yes' })).toBeTruthy()
  await ui.press({ key: 'rm-/r/a/safe-yes' })

  expect(runs).toEqual([['/bin/cli', 'remove-worktree', '/r/a', '/r/a/safe', '--yes', '--json']])
  await ui.unmount()
})

test('Clean up all lists the plan and runs each item through the CLI, reporting the refused one', { options: { allow_cleanup: true, cli_path: '/bin/cli' } }, async ($, on) => {
  const runs: (readonly string[])[] = []
  const items = [
    { kind: 'worktree', target: '/r/a/safe', label: 'done' },
    { kind: 'branch', target: 'old', label: 'old' },
  ]
  let store: unknown = { shape: 'model-3', value: { ...MODEL, pending: { kind: 'all', repo: '/r/a', target: '', label: 'all', items } } }
  let version = 1
  on('state.get', () => ({ value: { value: store, version } }))
  on('state.set', (_, e) => {
    const w = e as { value: unknown; ifVersion?: number }
    if (w.ifVersion !== undefined && w.ifVersion !== version) return { value: { isSet: false, version } }
    store = w.value
    version += 1
    return { value: { isSet: true, version } }
  })
  on('process.run', (_, e) => {
    runs.push(e.argv)
    const refuse = e.argv[1] === 'remove-worktree'
    return {
      value: {
        exitCode: refuse ? 1 : 0,
        stdout: JSON.stringify(refuse ? { ok: false, message: 'refusing: ignored files', undo: null } : { ok: true, message: 'deleted branch old', undo: 'git branch old abc' }),
        stderr: '',
      },
    }
  })
  on('mcp.connect', () => ({ value: { isConnected: true, server: 's' } }))
  on('mcp.call', () => ({ value: { content: [{ type: 'text', text: '[]' }], isError: false } }))

  const ui = await $.ui.mount({ ...PANE, surface: 'desktop' })
  expect(await ui.find({ type: 'Text', text: /Remove worktree done/ })).toBeTruthy()
  expect(await ui.find({ type: 'Text', text: /Delete branch old/ })).toBeTruthy()
  await ui.press({ key: 'all-yes' })

  expect(runs).toEqual([
    ['/bin/cli', 'remove-worktree', '/r/a', '/r/a/safe', '--yes', '--json'],
    ['/bin/cli', 'delete-branch', '/r/a', 'old', '--yes', '--json'],
  ])
  await ui.unmount()
})

test('the Clean up all button appears when there are at least two things to do', { options: { allow_cleanup: true } }, async ($, on) => {
  on('state.get', () => stored(MODEL))
  const ui = await $.ui.mount({ ...PANE, surface: 'desktop' })
  expect(await ui.find({ key: 'all' })).toBeTruthy() // one safe worktree and one merged branch
  await ui.unmount()
})

test('with only one thing to do there is no Clean up all button', { options: { allow_cleanup: true } }, async ($, on) => {
  on('state.get', () => stored({ ...MODEL, snap: { ...MODEL.snap, branches: [] } }))
  const ui = await $.ui.mount({ ...PANE, surface: 'desktop' })
  expect(await ui.find({ key: 'all' })).toBeFalsy()
  await ui.unmount()
})

/** Stateful store so `update` works; returns the latest stored model. */
function store($: { }, on: (e: string, h: (...a: any[]) => unknown) => void, m: object) {
  let current: unknown = { shape: 'model-3', value: m }
  let version = 1
  on('state.get', () => ({ value: { value: current, version } }))
  on('state.set', (_: unknown, e: unknown) => {
    const w = e as { value: unknown; ifVersion?: number }
    if (w.ifVersion !== undefined && w.ifVersion !== version) return { value: { isSet: false, version } }
    current = w.value
    version += 1
    return { value: { isSet: true, version } }
  })
  return () => (current as { value: any }).value
}

test('a confirmation made in another repo is never shown or run here', { options: { allow_cleanup: true, cli_path: '/bin/cli' } }, async ($, on) => {
  const runs: unknown[] = []
  const pending = { kind: 'branch', repo: '/r/OTHER', target: 'old', label: 'old' }
  const get = store($, on, { ...MODEL, pending })
  on('process.run', (_, e) => {
    runs.push(e.argv)
    return { value: { exitCode: 0, stdout: '{}', stderr: '' } }
  })
  on('mcp.connect', () => ({ value: { isConnected: true, server: 's' } }))
  on('mcp.call', () => ({ value: { content: [{ type: 'text', text: '[]' }], isError: false } }))
  const ui = await $.ui.mount({ ...PANE, surface: 'desktop' })
  expect(await ui.find({ key: 'del-old-yes' })).toBeFalsy() // no confirm bar for a pending action of another repo
  expect(await ui.find({ key: 'del-old' })).toBeTruthy() // the ordinary button is shown instead
  await ui.unmount()
  expect(runs).toEqual([])
  expect(get().pending).toEqual(pending)
})

test('without process detection the pane says so and offers no worktree removal', { options: { allow_cleanup: true } }, async ($, on) => {
  on('state.get', () => stored({ ...MODEL, procsOk: false }))
  const ui = await $.ui.mount({ ...PANE, surface: 'desktop' })
  expect(await ui.find({ type: 'Text', text: /needs lsof/ })).toBeTruthy()
  expect(await ui.find({ key: 'rm-/r/a/safe' })).toBeFalsy()
  expect(await ui.find({ key: 'all' })).toBeFalsy() // plan is down to one branch
  await ui.unmount()
})

test('a CLI setting that is a relative path turns cleanup off', { options: { allow_cleanup: true, cli_path: './evil' } }, async ($, on) => {
  on('state.get', () => stored(MODEL))
  const ui = await $.ui.mount({ ...PANE, surface: 'desktop' })
  expect(await ui.find({ type: 'Text', text: /absolute path or a plain program name/ })).toBeTruthy()
  expect(await ui.find({ key: 'rm-/r/a/safe' })).toBeFalsy()
  await ui.unmount()
})
