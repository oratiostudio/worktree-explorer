import { describe, expect, it } from "vitest";
import { planData, repoData, repoSummary, worktreeData } from "./screen";
import type { Snapshot, Worktree } from "./types";

const worktree: Worktree = {
  path: "/home/me/code/app-wt/spike", name: "spike", branch: "feat/spike", head: "abc", detached: false, isMain: false,
  locked: "SECRET reason", prunable: null, missing: false, dirty: { staged: 0, modified: 2, untracked: 0, conflicted: 0 },
  hasUpstream: false, upstreamGone: false, ignoredFiles: ["SECRET.env"], ahead: 0, behind: 0, uniqueVsDefault: 1, patchEquivalent: false,
  lastCommitTs: 1, lastAuthor: "SECRET author", lastSubject: "SECRET subject", stale: false,
  status: "NEEDS COMMIT", reasons: ["SECRET reason"], owner: { kind: "human", hint: "SECRET hint" },
};
const snap: Snapshot = {
  path: "/home/me/code/app", name: "app", defaultBranch: "main", base: "origin/main", remoteUrl: "SECRET url",
  currentBranch: "main", lastFetchTs: null, now: 10, worktrees: [worktree],
  branches: [{
    name: "feat/spike", sha: "abc", upstream: null, upstreamGone: false, aheadMain: 1, behindMain: 0, aheadUpstream: 0, behindUpstream: 0,
    lastCommitTs: 1, author: "SECRET author", subject: "SECRET subject", isDefault: false, isCurrent: false,
    worktree: "/home/me/code/app-wt/spike", merged: false, patchEquivalent: false, stale: false, status: "ahead", action: "Keep",
    rationale: "SECRET rationale", proof: ["SECRET proof"], deletable: false,
  }],
  remoteBranches: [], stashes: [{ name: "stash@{0}", message: "SECRET stash", ts: 1 }],
  graph: { main: [{ sha: "a", subject: "SECRET subject" }], branches: [] }, health: { score: 90, items: [] },
};

describe("screen data", () => {
  it("leaves out free text, file names and full paths", () => {
    const text = JSON.stringify([repoData(snap, {}), repoSummary("app", snap, {}, false), worktreeData(worktree, undefined)]);
    expect(text).not.toContain("SECRET");
    expect(text).not.toContain("/home/me");
    expect(text).toContain("feat/spike");
  });

  it("says what blocks a worktree in fixed terms", () => {
    const d = worktreeData(worktree, [{ pid: 1, command: "SECRET cmd", cwd: "/x", kind: "agent", label: "claude" }]);
    expect(d).toMatchObject({ locked: true, modified: 2, ignoredFiles: 1, programsRunning: ["agent"] });
    expect(JSON.stringify(d)).not.toContain("SECRET");
  });

  it("gives a verify result its verdicts and no reasons", () => {
    const d = planData(
      { defaultBranch: "main", defaultTip: "a", stashes: 0, branches: [{ name: "b", tip: "t", ok: false, reason: "SECRET" }], worktrees: [] },
      { "br:b": { verdict: "uniqueWork", reasons: ["SECRET"] } },
    );
    expect(d.branches).toEqual([{ name: "b", canBeRemoved: false, verdict: "uniqueWork" }]);
    expect(JSON.stringify(d)).not.toContain("SECRET");
  });
});
