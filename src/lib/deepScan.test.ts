import { describe, expect, it } from "vitest";
import { agentItems, scanRepo, verdictLabel, type ScanApi } from "./deepScan";
import type { ResetPlan } from "./types";

const wt = (name: string, ok: boolean) => ({ path: `/r/${name}`, name, branch: name, head: "a", ok, reasons: [], rebuildable: [], keep: [], bytes: 1 });
const plan: ResetPlan = {
  defaultBranch: "main", defaultTip: "a", stashes: 0,
  worktrees: [wt("done", true), wt("busy", false)],
  branches: [{ name: "old", tip: "a", ok: false, reason: "not on origin" }],
};
const api: ScanApi = {
  resetPlan: async () => plan,
  worktreeEvidence: async () => ({ verdict: "unique-work", reasons: ["x"] }),
  branchEvidence: async () => { throw new Error("boom"); },
};
const repo = { path: "/r", name: "r", viaWorktree: false };

describe("deep scan", () => {
  it("explains kept items only, and keeps a failed lookup as unknown", async () => {
    const r = await scanRepo(api, repo, false);
    expect(Object.keys(r.explained)).toEqual(["wt:/r/busy", "br:old"]);
    expect(r.explained["br:old"].verdict).toBe("unknown");
  });
  it("reports a repository that cannot be verified", async () => {
    const r = await scanRepo({ ...api, resetPlan: async () => { throw new Error("no origin"); } }, repo, false);
    expect(r.plan).toBeUndefined();
    expect(r.error).toContain("no origin");
  });
  it("gives the agent names and verdicts, kept first", async () => {
    const r = await scanRepo(api, repo, false);
    const items = agentItems(plan, r.explained);
    expect(items.map((i) => i.name)).toEqual(["busy", "old", "done"]);
    expect(items[0]).toEqual({ kind: "worktree", name: "busy", removable: false, verdict: "unique-work" });
  });
  it("labels an unrecognised verdict as unknown", () => {
    expect(verdictLabel("new-thing")).toBe(verdictLabel("unknown"));
  });
});
