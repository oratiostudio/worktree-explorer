import * as path from "node:path";
import type { Branch, Snapshot, Worktree } from "./types";

// Cleanup rules for the extension. The CLI re-checks everything when it runs, so these decide only what
// the page OFFERS; a stricter CLI answer always wins. Repo text (branch names, paths) is untrusted.

export interface Proc { pid: number; cwd: string; kind: string; label: string }
export interface Action { kind: "worktree" | "branch" | "prune"; repo: string; target: string; label: string }
export interface Outcome { ok: boolean; text: string; undo: string }

const clean = (v: unknown, max = 400): string => (typeof v === "string" ? v.replace(/[\u0000-\u001f\u007f-\u009f‎‏‪-‮⁦-⁩]/g, "") : "").slice(0, max);

/** An argument that cannot be read as a flag or smuggle a line break. */
export const safeArg = (s: string): boolean => s !== "" && !s.startsWith("-") && !/[\0\n\r]/.test(s);

export function parseProcs(text: string): Proc[] {
  const v: unknown = JSON.parse(text);
  if (!Array.isArray(v)) throw new Error("unexpected processes output");
  return v.map((p: Record<string, unknown>) => ({ pid: Number(p.pid) || 0, cwd: clean(p.cwd, 1000), kind: clean(p.kind), label: clean(p.label) || clean(p.command) }));
}

/** Live processes whose working directory is inside the worktree. */
export function liveIn(worktree: string, procs: Proc[]): Proc[] {
  const root = worktree.replace(/\/+$/, "");
  return procs.filter((p) => p.cwd === root || p.cwd.startsWith(root + "/"));
}

export const isStale = (w: Worktree): boolean => w.missing === true || (w.prunable !== undefined && w.prunable !== null);
export const staleCount = (s: Snapshot): number => s.worktrees.filter(isStale).length;

export function canRemoveWorktree(w: Worktree, procs: Proc[]): boolean {
  return w.status === "SAFE" && !w.isMain && !isStale(w) && liveIn(w.path, procs).length === 0 && path.isAbsolute(w.path) && safeArg(w.path);
}

export function canDeleteBranch(b: Branch): boolean {
  return b.action === "Delete" && !b.isDefault && b.isCurrent !== true && b.worktree === null && safeArg(b.name);
}

/** What may be offered for one repo. With no process list (no `lsof`, or it failed) no worktree is offered:
 *  nothing can be shown to be idle. */
export function actionsFor(s: Snapshot, procs: Proc[] | null): Action[] {
  if (!path.isAbsolute(s.path) || !safeArg(s.path)) return [];
  const out: Action[] = [];
  if (procs) for (const w of s.worktrees) if (canRemoveWorktree(w, procs)) out.push({ kind: "worktree", repo: s.path, target: w.path, label: w.branch ?? w.name });
  const stale = staleCount(s);
  if (stale > 0) out.push({ kind: "prune", repo: s.path, target: "", label: `${stale} stale record${stale === 1 ? "" : "s"}` });
  for (const b of s.branches) if (canDeleteBranch(b)) out.push({ kind: "branch", repo: s.path, target: b.name, label: b.name });
  return out;
}

export const sameAction = (a: Action, b: Action): boolean => a.kind === b.kind && a.repo === b.repo && a.target === b.target;

/** An action may run only if it is still on offer for the repo as it stands now. */
export const stillOffered = (a: Action, fresh: Snapshot, procs: Proc[] | null): boolean => fresh.path === a.repo && actionsFor(fresh, procs).some((x) => sameAction(x, a));

export function argvFor(a: Action): string[] {
  if (a.kind === "worktree") return ["remove-worktree", a.repo, a.target, "--yes", "--json"];
  if (a.kind === "branch") return ["delete-branch", a.repo, a.target, "--yes", "--json"];
  return ["prune", a.repo, "--yes", "--json"];
}

export function describe(a: Action): string {
  if (a.kind === "worktree") return `Remove worktree ${a.label}`;
  if (a.kind === "branch") return `Delete branch ${a.label}`;
  return `Prune ${a.label}`;
}

/** What the CLI printed for a changing command (`--json` on stdout; a refusal exits 1). */
export function parseOutcome(r: { exitCode: number; stdout: string; stderr: string }): Outcome {
  try {
    const v = JSON.parse(r.stdout) as Record<string, unknown>;
    if (typeof v.message === "string") return { ok: v.ok === true && r.exitCode === 0, text: clean(v.message), undo: clean(v.undo) };
  } catch {
    // fall through to stderr
  }
  return { ok: false, text: clean(r.stderr.trim() || r.stdout.trim() || `exit code ${r.exitCode}`), undo: "" };
}
