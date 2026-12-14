import { execFile, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { type Asset, CLI_VERSION, names, urlFor } from "./release";

const MAX_BYTES = 50 * 1024 * 1024;

export interface FetchLike {
  (url: string, init?: { signal?: AbortSignal }): Promise<{
    ok: boolean;
    status: number;
    headers: { get(name: string): string | null };
    arrayBuffer(): Promise<ArrayBuffer>;
  }>;
}

export function sha256Hex(bytes: Uint8Array): string {
  return createHash("sha256").update(bytes).digest("hex");
}

/** Downloads `url` over HTTPS and returns its bytes only if their SHA-256 is `expected`. */
export async function downloadVerified(url: string, expected: string, fetchImpl: FetchLike = fetch, timeoutMs = 60_000): Promise<Buffer> {
  const res = await fetchImpl(url, { signal: AbortSignal.timeout(timeoutMs) });
  if (!res.ok) throw new Error(`the download failed (HTTP ${res.status})`);
  if (Number(res.headers.get("content-length") ?? 0) > MAX_BYTES) throw new Error("the download is larger than expected, so it was refused");
  const bytes = Buffer.from(await res.arrayBuffer());
  if (bytes.length > MAX_BYTES) throw new Error("the download is larger than expected, so it was refused");
  if (sha256Hex(bytes) !== expected) throw new Error("the downloaded file does not match its expected checksum, so it was discarded");
  return bytes;
}

/** Windows has no `tar` on the PATH that is guaranteed to read zip files; the system's own bsdtar does. */
function tarProgram(): string {
  return process.platform === "win32" ? path.join(process.env.SystemRoot ?? "C:\\Windows", "System32", "tar.exe") : "tar";
}

function run(file: string, args: string[], timeoutMs = 30_000): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(file, args, { timeout: timeoutMs, windowsHide: true }, (err, stdout, stderr) =>
      err ? reject(new Error((stderr || err.message).toString().trim().split("\n")[0] || "the command failed")) : resolve(stdout),
    );
  });
}

/** Unpacks an archive (GNU tar cannot detect gzip on stdin, so it is told) by feeding its bytes to `tar` on stdin, so the downloaded bytes never touch a file of ours. */
function untar(archive: Uint8Array, into: string, gzip: boolean, timeoutMs = 60_000): Promise<void> {
  return new Promise((resolve, reject) => {
    const child = spawn(tarProgram(), [gzip ? "-xzf" : "-xf", "-", "-C", into], { stdio: ["pipe", "ignore", "pipe"], windowsHide: true, timeout: timeoutMs });
    let err = "";
    child.stderr.on("data", (d: Buffer) => (err += d.toString()));
    child.on("error", (e) => reject(e));
    child.on("close", (code) => (code === 0 ? resolve() : reject(new Error(err.trim().split("\n")[0] || "could not unpack the download"))));
    child.stdin.on("error", () => undefined); // a failing tar reports through its exit code
    child.stdin.end(archive);
  });
}

/** Downloads, verifies and unpacks the CLI into `destDir`, and returns the program's path. */
export async function installCli(destDir: string, asset: Asset, opts: { baseUrl?: string; fetchImpl?: FetchLike } = {}): Promise<string> {
  const bytes = await downloadVerified(urlFor(asset, opts.baseUrl), asset.sha256, opts.fetchImpl);
  const { dir } = names(asset);
  const work = await fs.mkdtemp(path.join(os.tmpdir(), "worktree-explorer-"));
  try {
    await untar(bytes, work, asset.ext === "tar.gz");
    const unpacked = path.join(work, dir, asset.bin);
    if (!(await fs.lstat(unpacked)).isFile()) throw new Error("the archive does not contain the expected program");
    await fs.mkdir(destDir, { recursive: true });
    const finalPath = path.join(destDir, asset.bin);
    await fs.copyFile(unpacked, finalPath);
    await fs.chmod(finalPath, 0o755);
    return finalPath;
  } finally {
    await fs.rm(work, { recursive: true, force: true });
  }
}

/** True if `program --version` runs and reports the version we expect (or any version, when none is given). */
export async function reportsVersion(program: string, version?: string): Promise<boolean> {
  try {
    const out = await run(program, ["--version"], 10_000);
    return version ? out.trim() === `worktree-explorer-cli ${version}` : out.includes("worktree-explorer-cli");
  } catch {
    return false;
  }
}

export const managedDir = (storageRoot: string): string => path.join(storageRoot, "cli", `v${CLI_VERSION}`);
