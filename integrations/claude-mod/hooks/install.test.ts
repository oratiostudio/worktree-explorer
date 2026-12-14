import { expect, test } from 'claude-code/testing'

import { allAssets, assetFor, concat, names, sha256, tarProgram, urlFor, CLI_VERSION } from './install'

const bytes = (s: string) => new TextEncoder().encode(s)

test('sha256 matches the standard test vectors', () => {
  expect(sha256(bytes(''))).toBe('e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855')
  expect(sha256(bytes('abc'))).toBe('ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad')
  expect(sha256(bytes('abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq'))).toBe('248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1')
  // A multi-block input, and lengths either side of the padding boundary (55, 56, 64 bytes).
  expect(sha256(new Uint8Array(1_000_000).fill(97))).toBe('cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0')
  expect(sha256(new Uint8Array(55).fill(97))).toBe('9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318')
  expect(sha256(new Uint8Array(56).fill(97))).toBe('b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a')
  expect(sha256(new Uint8Array(64).fill(97))).toBe('ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb')
})

test('the right release file is chosen for the machine, and unsupported ones get none', () => {
  expect(assetFor('Darwin', 'arm64')?.target).toBe('aarch64-apple-darwin')
  expect(assetFor('Darwin', 'x86_64')?.target).toBe('x86_64-apple-darwin')
  expect(assetFor('Linux', 'x86_64')?.target).toBe('x86_64-unknown-linux-gnu')
  expect(assetFor('Windows_NT', 'x86_64')?.ext).toBe('zip')
  expect(assetFor('Linux', 'aarch64')).toBeUndefined()
  expect(assetFor('FreeBSD', 'x86_64')).toBeUndefined()
})

test('the URL and names follow the release workflow, over https from the project release only', () => {
  const a = assetFor('Darwin', 'arm64')!
  expect(names(a).archive).toBe(`worktree-explorer-cli-v${CLI_VERSION}-aarch64-apple-darwin.tar.gz`)
  for (const x of allAssets()) {
    expect(urlFor(x).startsWith('https://github.com/oratiostudio/worktree-explorer/releases/download/')).toBe(true)
    expect(x.sha256).toMatch(/^[0-9a-f]{64}$/)
  }
})

test('concat joins pieces in order; Windows uses its own tar', () => {
  expect(Array.from(concat([new Uint8Array([1, 2]), new Uint8Array([]), new Uint8Array([3])]))).toEqual([1, 2, 3])
  expect(tarProgram(true)).toBe('C:\\Windows\\System32\\tar.exe')
  expect(tarProgram(false)).toBe('tar')
})
