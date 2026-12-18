// The command-line tool `/worktrees-install` downloads. The version and each file's SHA-256 are pinned,
// taken from the matching GitHub release's `.sha256` files, so a download is used only if it is
// byte-for-byte the one published for that version. When the CLI is released again, bump CLI_VERSION and
// replace the hashes (integrations/vscode/src/release.ts holds the same pins; a test keeps them equal).
export const REPO = 'oratiostudio/worktree-explorer'
export const CLI_VERSION = '0.4.0'
export const MAX_DOWNLOAD = 50 * 1024 * 1024

export type Asset = { target: string; ext: 'tar.gz' | 'zip'; bin: string; sha256: string }

const ASSETS: Record<string, Asset> = {
  'darwin-arm64': { target: 'aarch64-apple-darwin', ext: 'tar.gz', bin: 'worktree-explorer-cli', sha256: 'b17cbb34861414c5058c6c449940ae0b217392f4c0e74ca14ec60e53bc3ecb6d' },
  'darwin-x64': { target: 'x86_64-apple-darwin', ext: 'tar.gz', bin: 'worktree-explorer-cli', sha256: '2b8532634d96029fcd8d678c4a301805517f52f8a685b0d3c75beec9e563a11e' },
  'linux-x64': { target: 'x86_64-unknown-linux-gnu', ext: 'tar.gz', bin: 'worktree-explorer-cli', sha256: 'bbb2474da3886cd6def426bcb55ed51ab0f1cf486798e3905a8805fe4970d42a' },
  'win32-x64': { target: 'x86_64-pc-windows-msvc', ext: 'zip', bin: 'worktree-explorer-cli.exe', sha256: '54c446575e48f9ea9703e476c6b335ff1ec04e111de6fb79a051e3791ebdff76' },
}

export const allAssets = (): Asset[] => Object.values(ASSETS)

/** Picks the release file for the machine, from `$.session.machine()`'s uname-style words. */
export function assetFor(sysname: string, machine: string): Asset | undefined {
  const os = /^darwin/i.test(sysname) ? 'darwin' : /^linux/i.test(sysname) ? 'linux' : /^(windows|mingw|msys|cygwin)/i.test(sysname) ? 'win32' : ''
  const arch = /^(arm64|aarch64)$/i.test(machine) ? 'arm64' : /^(x86_64|amd64|x64)$/i.test(machine) ? 'x64' : ''
  return ASSETS[`${os}-${arch}`]
}

export function names(a: Asset): { archive: string; dir: string } {
  const dir = `worktree-explorer-cli-v${CLI_VERSION}-${a.target}`
  return { archive: `${dir}.${a.ext}`, dir }
}

export const urlFor = (a: Asset): string => `https://github.com/${REPO}/releases/download/v${CLI_VERSION}/${names(a).archive}`

const K = [
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]

/** SHA-256 of `bytes` as lowercase hex. The mod has no Node crypto, so this is the plain algorithm. */
export function sha256(bytes: Uint8Array): string {
  const h = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19]
  const bitLen = bytes.length * 8
  const padded = new Uint8Array(((bytes.length + 9 + 63) >> 6) << 6)
  padded.set(bytes)
  padded[bytes.length] = 0x80
  const view = new DataView(padded.buffer)
  view.setUint32(padded.length - 8, Math.floor(bitLen / 0x100000000))
  view.setUint32(padded.length - 4, bitLen >>> 0)
  const w = new Uint32Array(64)
  for (let off = 0; off < padded.length; off += 64) {
    for (let i = 0; i < 16; i++) w[i] = view.getUint32(off + i * 4)
    for (let i = 16; i < 64; i++) {
      const a = w[i - 15] as number
      const b = w[i - 2] as number
      const s0 = ((a >>> 7) | (a << 25)) ^ ((a >>> 18) | (a << 14)) ^ (a >>> 3)
      const s1 = ((b >>> 17) | (b << 15)) ^ ((b >>> 19) | (b << 13)) ^ (b >>> 10)
      w[i] = ((w[i - 16] as number) + s0 + (w[i - 7] as number) + s1) >>> 0
    }
    let [a, b, c, d, e, f, g, hh] = h as [number, number, number, number, number, number, number, number]
    for (let i = 0; i < 64; i++) {
      const S1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7))
      const ch = (e & f) ^ (~e & g)
      const t1 = (hh + S1 + ch + (K[i] as number) + (w[i] as number)) >>> 0
      const S0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10))
      const maj = (a & b) ^ (a & c) ^ (b & c)
      const t2 = (S0 + maj) >>> 0
      hh = g
      g = f
      f = e
      e = (d + t1) >>> 0
      d = c
      c = b
      b = a
      a = (t1 + t2) >>> 0
    }
    const add = [a, b, c, d, e, f, g, hh]
    for (let i = 0; i < 8; i++) h[i] = ((h[i] as number) + (add[i] as number)) >>> 0
  }
  return h.map(x => x.toString(16).padStart(8, '0')).join('')
}

export function concat(parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0))
  let at = 0
  for (const p of parts) {
    out.set(p, at)
    at += p.length
  }
  return out
}

/** Where `tar` is: Windows's own bsdtar (which reads zip) rather than whatever is first on the PATH. */
export const tarProgram = (isWindows: boolean): string => (isWindows ? 'C:\\Windows\\System32\\tar.exe' : 'tar')

/**
 * Downloads, verifies and unpacks the pinned CLI under `<root>/bin/v<version>/`, and returns its path.
 * `$` is the mod's engine handle.
 */
export async function installCli($: any, root: string): Promise<{ path: string } | { error: string }> {
  const m = await $.session.machine()
  const asset = assetFor(String(m.sysname), String(m.machine))
  if (!asset) return { error: `There is no prebuilt worktree-explorer-cli for ${m.sysname}/${m.machine}. Build it from source (cargo build --release -p worktree-cli).` }
  const isWindows = asset.ext === 'zip'
  const { archive, dir } = names(asset)
  const dest = `${root}/bin/v${CLI_VERSION}`

  const parts: Uint8Array[] = []
  let total = 0
  const feed = $.http.stream(urlFor(asset), { timeoutMs: 120000 }, { as: 'bytes' })
  for await (const c of feed) {
    if (typeof c.base64 !== 'string') continue
    const b = Uint8Array.fromBase64(c.base64)
    total += b.length
    if (total > MAX_DOWNLOAD) return { error: 'The download is larger than expected, so it was refused.' }
    parts.push(b)
  }
  const res = await feed.result
  if (!res.ok) return { error: `The download failed (HTTP ${res.status}).` }
  const bytes = concat(parts)
  if (sha256(bytes) !== asset.sha256) return { error: 'The downloaded file does not match its expected checksum, so it was discarded.' }

  const archivePath = `${dest}/${archive}`
  await $.fs.write(archivePath, { base64: bytes.toBase64() })
  try {
    const x = await $.process.run([tarProgram(isWindows), '-xf', archivePath, '-C', dest], { timeoutMs: 60000 })
    if (x.exitCode !== 0) return { error: `Could not unpack the download: ${String(x.stderr).split('\n')[0] ?? ''}` }
  } finally {
    await $.fs.remove(archivePath).catch(() => undefined)
  }
  const path = `${dest}/${dir}/${asset.bin}`
  if (!isWindows) await $.process.run(['chmod', '755', path], { timeoutMs: 10000 })
  const v = await $.process.run([path, '--version'], { timeoutMs: 10000 })
  if (v.exitCode !== 0 || String(v.stdout).trim() !== `worktree-explorer-cli ${CLI_VERSION}`) return { error: 'The downloaded program did not run as expected.' }
  return { path }
}
