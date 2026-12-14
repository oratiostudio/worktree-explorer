import { execFile } from "node:child_process";
import * as path from "node:path";
import type { RepoRef, Snapshot } from "./types";
import { parseProcs, type Proc } from "./cleanup";

const TIMEOUT_MS = 60_000;
const MAX_BYTES = 64 * 1024 * 1024;

/** Only an absolute path or a bare command name may be run: nothing with a relative
 *  path, shell syntax or flags, so a setting cannot smuggle in extra arguments. */
export function cliOk(p: string): boolean {
  return p.length > 0 && (path.isAbsolute(p) || /^[A-Za-z0-9._-]+$/.test(p));
}

/** Runs the CLI by argument vector (no shell) and returns its stdout. */
export function run(cli: string, args: string[], timeoutMs = TIMEOUT_MS): Promise<string> {
  return new Promise((resolve, reject) => {
    if (!cliOk(cli)) return reject(new Error("worktreeExplorer.cliPath must be a command name or an absolute path"));
    execFile(cli, args, { timeout: timeoutMs, maxBuffer: MAX_BYTES, windowsHide: true }, (err, stdout, stderr) => {
      if (err) {
        const code = (err as NodeJS.ErrnoException).code;
        if (code === "ENOENT") return reject(new Error(`Cannot find "${cli}". Install worktree-explorer-cli or set worktreeExplorer.cliPath.`));
        return reject(new Error((stderr || err.message).toString().trim().split("\n")[0] || "the command failed"));
      }
      resolve(stdout);
    });
  });
}

export async function scan(cli: string, root: string): Promise<RepoRef[]> {
  return JSON.parse(await run(cli, ["scan", "--root", root, "--json"])) as RepoRef[];
}

export async function snapshot(cli: string, repo: string): Promise<Snapshot> {
  return JSON.parse(await run(cli, ["snapshot", repo, "--json"])) as Snapshot;
}

/** Live processes per repo; null where they cannot be listed (no `lsof`), so no worktree removal is offered. */
export async function processes(cli: string, repo: string): Promise<Proc[] | null> {
  try {
    return parseProcs(await run(cli, ["processes", repo, "--json"]));
  } catch {
    return null;
  }
}

/** Runs a changing command and returns what it printed even when it refuses (exit 1 with a JSON message). */
export function runAction(cli: string, args: string[], timeoutMs = 120_000): Promise<{ exitCode: number; stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => {
    if (!cliOk(cli)) return reject(new Error("worktreeExplorer.cliPath must be a command name or an absolute path"));
    execFile(cli, args, { timeout: timeoutMs, maxBuffer: MAX_BYTES, windowsHide: true }, (err, stdout, stderr) => {
      if (err && (err as NodeJS.ErrnoException).code === "ENOENT") return reject(new Error(`Cannot find "${cli}".`));
      const code = err ? ((err as { code?: unknown }).code) : 0;
      resolve({ exitCode: typeof code === "number" ? code : err ? 1 : 0, stdout: stdout.toString(), stderr: stderr.toString() });
    });
  });
}

export interface Loaded { snapshots: Snapshot[]; errors: string[]; procs?: Record<string, Proc[] | null> }

/** Scans every root, dedupes repos, and snapshots them a few at a time. A repo that
 *  fails is reported and skipped; it does not hide the others. */
export async function loadAll(cli: string, roots: string[], concurrency = 4, withProcs = false): Promise<Loaded> {
  const errors: string[] = [];
  const seen = new Map<string, RepoRef>();
  for (const root of roots) {
    try {
      for (const r of await scan(cli, root)) if (!r.viaWorktree && !seen.has(r.path)) seen.set(r.path, r);
    } catch (e) {
      errors.push(`${root}: ${(e as Error).message}`);
    }
  }
  const repos = [...seen.values()];
  const snapshots: Snapshot[] = [];
  for (let i = 0; i < repos.length; i += concurrency) {
    const results = await Promise.allSettled(repos.slice(i, i + concurrency).map((r) => snapshot(cli, r.path)));
    results.forEach((res, j) => {
      if (res.status === "fulfilled") snapshots.push(res.value);
      else errors.push(`${repos[i + j]?.name}: ${(res.reason as Error).message}`);
    });
  }
  snapshots.sort((a, b) => a.name.localeCompare(b.name));
  if (!withProcs) return { snapshots, errors };
  const procs: Record<string, Proc[] | null> = {};
  for (let i = 0; i < snapshots.length; i += concurrency) {
    await Promise.all(snapshots.slice(i, i + concurrency).map(async (s) => { procs[s.path] = await processes(cli, s.path); }));
  }
  return { snapshots, errors, procs };
}
