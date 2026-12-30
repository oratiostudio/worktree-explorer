// The deep scan: what `verify` says can go in each repository, and why each kept item stays. Reads and fetches only; removes nothing.
import type { AgentItem, Evidence, RepoRef, ResetPlan } from "./types";

export interface ScanResult { repo: RepoRef; at: number; plan?: ResetPlan; explained: Record<string, Evidence>; error?: string }

export interface ScanApi {
  resetPlan: (repo: string, ack: boolean) => Promise<ResetPlan>;
  worktreeEvidence: (repo: string, path: string) => Promise<Evidence>;
  branchEvidence: (repo: string, branch: string) => Promise<Evidence>;
}

const LABELS: Record<string, string> = {
  allOnDefault: "the work is already on the default branch",
  superseded: "the work is already on the default branch",
  "superseded-but-dirty": "the commits are on the default branch, but uncommitted changes are not",
  partlyOnDefault: "only part of the work is on the default branch",
  "partly-on-default": "only part of the work is on the default branch",
  uniqueWork: "holds work that is not on the default branch",
  "unique-work": "holds work that is not on the default branch",
  unknown: "could not tell what is on the default branch",
};
export const verdictLabel = (v: string) => LABELS[v] ?? LABELS.unknown;

/** Evidence for every item the plan keeps, keyed `wt:<path>` or `br:<name>`. A failed lookup is shown as unknown, never dropped. */
export async function explainKept(api: ScanApi, repo: string, plan: ResetPlan): Promise<Record<string, Evidence>> {
  const out: Record<string, Evidence> = {};
  const add = async (key: string, get: () => Promise<Evidence>) => {
    try { out[key] = await get(); } catch (e) { out[key] = { verdict: "unknown", reasons: [String(e)] }; }
  };
  for (const w of plan.worktrees) if (!w.ok) await add(`wt:${w.path}`, () => api.worktreeEvidence(repo, w.path));
  for (const b of plan.branches) if (!b.ok) await add(`br:${b.name}`, () => api.branchEvidence(repo, b.name));
  return out;
}

export async function scanRepo(api: ScanApi, repo: RepoRef, ack: boolean): Promise<ScanResult> {
  const at = Math.floor(Date.now() / 1000);
  try {
    const plan = await api.resetPlan(repo.path, ack);
    return { repo, at, plan, explained: await explainKept(api, repo.path, plan) };
  } catch (e) {
    return { repo, at, explained: {}, error: String(e) };
  }
}

/** What the agent review is told: names and fixed verdicts only, never free text from the repository. Kept items come first. */
export function agentItems(plan: ResetPlan, explained: Record<string, Evidence>): AgentItem[] {
  const items: AgentItem[] = [
    ...plan.worktrees.map((w) => ({ kind: "worktree" as const, name: w.name, removable: w.ok, verdict: explained[`wt:${w.path}`]?.verdict ?? null })),
    ...plan.branches.map((b) => ({ kind: "branch" as const, name: b.name, removable: b.ok, verdict: explained[`br:${b.name}`]?.verdict ?? null })),
  ];
  return items.sort((a, b) => Number(a.removable) - Number(b.removable));
}
