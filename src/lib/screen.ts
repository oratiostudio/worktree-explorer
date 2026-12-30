// What the chat box tells Claude about each screen: names, fixed words and counts. Commit messages, reasons, error texts and full paths are
// left out here, and the backend filters the result again (src-tauri/src/ask.rs).
import type { Evidence, Proc, ResetPlan, Snapshot, Worktree } from "./types";

const lastPart = (p: string) => p.split(/[\\/]/).filter(Boolean).pop() ?? "";

export function worktreeData(w: Worktree, procs: Proc[] | undefined) {
  return {
    name: w.name, branch: w.branch, status: w.status, mainCheckout: w.isMain, detached: w.detached,
    locked: w.locked !== null, folderMissing: w.missing || w.prunable !== null, stale: w.stale,
    conflicted: w.dirty.conflicted, staged: w.dirty.staged, modified: w.dirty.modified, untracked: w.dirty.untracked,
    ignoredFiles: w.ignoredFiles.length, unpushedCommits: w.ahead, behindUpstream: w.behind, hasUpstream: w.hasUpstream, upstreamDeleted: w.upstreamGone,
    commitsNotOnDefault: w.uniqueVsDefault, contentOnDefault: w.patchEquivalent, lastCommitTs: w.lastCommitTs, owner: w.owner.kind,
    programsRunning: [...new Set((procs ?? []).map((p) => p.kind))],
  };
}

export function repoData(snap: Snapshot, activity: Record<string, Proc[]>) {
  return {
    name: snap.name, defaultBranch: snap.defaultBranch, currentBranch: snap.currentBranch, healthScore: snap.health.score,
    healthItems: snap.health.items.map((i) => ({ item: i.label, count: i.count, penalty: i.penalty })),
    now: snap.now, lastFetchTs: snap.lastFetchTs,
    worktrees: snap.worktrees.map((w) => worktreeData(w, activity[w.path])),
    branches: snap.branches.map((b) => ({
      name: b.name, status: b.status, recommended: b.action, isDefault: b.isDefault, deletable: b.deletable, merged: b.merged,
      contentOnDefault: b.patchEquivalent, upstreamDeleted: b.upstreamGone, hasUpstream: b.upstream !== null,
      aheadOfDefault: b.aheadMain, behindDefault: b.behindMain, unpushedCommits: b.aheadUpstream,
      worktree: b.worktree === null ? null : lastPart(b.worktree), lastCommitTs: b.lastCommitTs,
    })),
    remoteOnlyBranches: snap.remoteBranches.filter((r) => !r.hasLocal).map((r) => ({ name: r.name, merged: r.merged, aheadOfDefault: r.aheadMain })),
    stashes: snap.stashes.length,
  };
}

/** One repository on the overview: counts only, so many repositories still fit. */
export function repoSummary(name: string, snap: Snapshot | undefined, activity: Record<string, Proc[]>, failed: boolean) {
  if (!snap) return { name, notRead: true, failed };
  const byStatus: Record<string, number> = {};
  for (const w of snap.worktrees) byStatus[w.status] = (byStatus[w.status] ?? 0) + 1;
  return {
    name, healthScore: snap.health.score, worktreesByStatus: byStatus, branches: snap.branches.length,
    mergedBranchesToDelete: snap.branches.filter((b) => b.action === "Delete").length,
    agentsRunning: snap.worktrees.filter((w) => activity[w.path]?.some((p) => p.kind === "agent")).length,
  };
}

/** A Verify or Deep scan result: what can go and what is kept, with the verdict where one was looked up. */
export function planData(plan: ResetPlan, explained: Record<string, Evidence>) {
  return {
    defaultBranch: plan.defaultBranch, stashes: plan.stashes,
    worktrees: plan.worktrees.map((w) => ({ name: w.name, branch: w.branch, canBeRemoved: w.ok, verdict: explained[`wt:${w.path}`]?.verdict ?? null, rebuildableFiles: w.rebuildable.length, filesToBackUp: w.keep.length, bytes: w.bytes })),
    branches: plan.branches.map((b) => ({ name: b.name, canBeRemoved: b.ok, verdict: explained[`br:${b.name}`]?.verdict ?? null })),
  };
}
