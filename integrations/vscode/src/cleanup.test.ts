import { describe, expect, it } from "vitest";
import { actionsFor, argvFor, canDeleteBranch, canRemoveWorktree, describe as describeAction, liveIn, parseOutcome, parseProcs, safeArg, stillOffered } from "./cleanup";
import { offered, render } from "./render";
import type { Branch, Snapshot, Worktree } from "./types";

const wt = (over: Partial<Worktree> = {}): Worktree => ({ path: "/r/wt", name: "wt", branch: "feat", isMain: false, missing: false, status: "SAFE", reasons: [], owner: { kind: "human", hint: "" }, ...over });
const br = (over: Partial<Branch> = {}): Branch => ({ name: "old", status: "merged", action: "Delete", rationale: "", isDefault: false, isCurrent: false, worktree: null, ...over });
const snap = (w: Worktree[] = [wt()], b: Branch[] = [br()]): Snapshot => ({ path: "/r", name: "r", defaultBranch: "main", health: { score: 90 }, worktrees: w, branches: b });
const busy = [{ pid: 1, cwd: "/r/wt/src", kind: "agent", label: "Claude Code" }];

describe("what is offered", () => {
  it("offers only a SAFE, non-main, non-stale worktree with nothing running in it", () => {
    expect(canRemoveWorktree(wt(), [])).toBe(true);
    expect(canRemoveWorktree(wt({ status: "NEEDS PUSH" }), [])).toBe(false);
    expect(canRemoveWorktree(wt({ isMain: true }), [])).toBe(false);
    expect(canRemoveWorktree(wt({ missing: true }), [])).toBe(false);
    expect(canRemoveWorktree(wt({ prunable: "gitdir file points to non-existent location" }), [])).toBe(false);
    expect(canRemoveWorktree(wt(), busy)).toBe(false);
    expect(canRemoveWorktree(wt({ path: "relative/wt" }), [])).toBe(false);
    expect(canRemoveWorktree(wt({ path: "/r/wt\nx" }), [])).toBe(false);
  });
  it("matches a process inside the worktree but not a sibling with the same prefix", () => {
    expect(liveIn("/r/wt", [{ pid: 2, cwd: "/r/wt-other", kind: "", label: "" }])).toEqual([]);
    expect(liveIn("/r/wt/", busy)).toHaveLength(1);
  });
  it("offers a branch only when the CLI suggests Delete and nothing holds it", () => {
    expect(canDeleteBranch(br())).toBe(true);
    for (const o of [{ action: "Keep" }, { isDefault: true }, { isCurrent: true }, { worktree: "/r/wt" }, { name: "--force" }] as Partial<Branch>[]) expect(canDeleteBranch(br(o))).toBe(false);
  });
  it("offers no worktree removal without a process list, but still branches and prune", () => {
    const s = snap([wt(), wt({ path: "/r/gone", missing: true, name: "gone" })]);
    expect(actionsFor(s, null).map((a) => a.kind)).toEqual(["prune", "branch"]);
    expect(actionsFor(s, []).map((a) => a.kind)).toEqual(["worktree", "prune", "branch"]);
  });
  it("offers nothing for a repo path that is relative or starts with a dash", () => {
    expect(actionsFor({ ...snap(), path: "r" }, [])).toEqual([]);
    expect(actionsFor({ ...snap(), path: "-r" }, [])).toEqual([]);
  });
});

describe("running", () => {
  it("builds argument lists the CLI takes, always with --yes --json", () => {
    expect(argvFor({ kind: "worktree", repo: "/r", target: "/r/wt", label: "" })).toEqual(["remove-worktree", "/r", "/r/wt", "--yes", "--json"]);
    expect(argvFor({ kind: "branch", repo: "/r", target: "old", label: "" })).toEqual(["delete-branch", "/r", "old", "--yes", "--json"]);
    expect(argvFor({ kind: "prune", repo: "/r", target: "", label: "" })).toEqual(["prune", "/r", "--yes", "--json"]);
    expect(describeAction({ kind: "branch", repo: "/r", target: "old", label: "old" })).toBe("Delete branch old");
  });
  it("re-checks against the repo as it is now", () => {
    const a = actionsFor(snap(), [])[0]!;
    expect(stillOffered(a, snap(), [])).toBe(true);
    expect(stillOffered(a, snap([wt({ status: "NEEDS COMMIT" })]), [])).toBe(false); // got dirty
    expect(stillOffered(a, snap(), busy)).toBe(false); // an agent started
    expect(stillOffered(a, snap(), null)).toBe(false); // process list lost
    expect(stillOffered(a, { ...snap(), path: "/other" }, [])).toBe(false);
  });
  it("reads the CLI's JSON, a refusal and a failure", () => {
    expect(parseOutcome({ exitCode: 0, stdout: '{"ok":true,"message":"Removed wt","undo":"git worktree add x"}', stderr: "" })).toEqual({ ok: true, text: "Removed wt", undo: "git worktree add x" });
    expect(parseOutcome({ exitCode: 1, stdout: '{"ok":false,"message":"has uncommitted changes"}', stderr: "" })).toMatchObject({ ok: false, text: "has uncommitted changes" });
    expect(parseOutcome({ exitCode: 2, stdout: "", stderr: "boom" })).toEqual({ ok: false, text: "boom", undo: "" });
    expect(parseOutcome({ exitCode: 0, stdout: '{"ok":true,"message":"x\\u202e"}', stderr: "" }).text).toBe("x");
  });
  it("parses processes and refuses junk", () => {
    expect(parseProcs('[{"pid":3,"cwd":"/a","kind":"agent","command":"c"}]')[0]).toMatchObject({ pid: 3, cwd: "/a", label: "c" });
    expect(() => parseProcs("{}")).toThrow();
    expect(safeArg("a\nb")).toBe(false);
  });
});

describe("page", () => {
  const data = { snapshots: [snap([wt(), wt({ path: "/r/gone", name: "gone", missing: true })])], errors: [], procs: { "/r": [] as never[] } };
  it("shows no cleanup buttons unless cleanup is on", () => {
    const html = render(data, "N", "csp:");
    expect(html).not.toContain('data-act="');
    expect(html).toContain("read-only");
  });
  it("numbers the buttons from the host's own list, and sends only numbers back", () => {
    const html = render(data, "N", "csp:", new Date(), true);
    const n = offered(data).length;
    expect(n).toBe(3); // worktree, prune, branch
    expect((html.match(/data-act="\d+"/g) ?? []).length).toBe(n);
    expect(html).not.toContain('data-target');
    expect(html).toContain("cleanup on");
  });
});
