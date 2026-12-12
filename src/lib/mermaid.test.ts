import { describe, expect, it } from "vitest";
import { esc, gid, gitGraphCode, topologyCode } from "./mermaid";
import type { Snapshot } from "./types";

const snap = (over: Partial<Snapshot> = {}): Snapshot => ({
  path: "/r", name: "r", defaultBranch: "main", base: "origin/main", remoteUrl: null, currentBranch: "main",
  lastFetchTs: null, now: 0, worktrees: [], branches: [], remoteBranches: [], stashes: [],
  graph: { main: [{ sha: "aaaaaaa", subject: "a" }, { sha: "bbbbbbb", subject: "b" }], branches: [] },
  health: { score: 100, items: [] }, ...over,
});
const gb = (name: string, ahead = 1, forkIndex = 0) => ({ name, forkIndex, older: false, commits: [{ sha: `c-${name}`.slice(0, 7), subject: "x" }], ahead, hasWorktree: false });

describe("gitGraphCode", () => {
  it("keeps branch names unique when sanitising collapses them", () => {
    const code = gitGraphCode(snap({ graph: { main: snap().graph.main, branches: [gb("feat x"), gb("feat-x"), gb("日本"), gb("中文")] } }));
    const names = [...code.matchAll(/^\s*branch "(.+)"$/gm)].map((m) => m[1]);
    expect(new Set(names).size).toBe(names.length);
    expect(names).toHaveLength(4);
  });

  it("never repeats a commit id, including the '+N more' markers", () => {
    const code = gitGraphCode(snap({ graph: { main: snap().graph.main, branches: [gb("one", 5), gb("two", 5)] } }));
    const ids = [...code.matchAll(/commit id: "([^"]+)"/g)].map((m) => m[1]);
    expect(new Set(ids).size).toBe(ids.length);
  });

  it("uses the default branch name as the main branch", () => {
    expect(gitGraphCode(snap({ defaultBranch: "master" }))).toContain('mainBranchName: "master"');
  });
});

describe("labels", () => {
  it("does not split an emoji when truncating", () => {
    const out = esc("😀".repeat(40), 10);
    expect(Array.from(out).every((c) => c.codePointAt(0)! < 0xd800 || c.codePointAt(0)! > 0xdfff)).toBe(true);
  });
  it("strips characters that could break out of a quoted node label", () => {
    expect(esc('a"b<c>d`e#f')).not.toMatch(/["<>`#]/);
  });
  it("gid only emits safe characters", () => {
    expect(gid("feat/x y:z")).toMatch(/^[A-Za-z0-9_./-]+$/);
  });
});

describe("topologyCode", () => {
  const palette = Object.fromEntries(
    ["bg", "fg", "muted", "border", "surface", "accent", "success", "attention", "severe", "danger", "done", "neutral", "accentBg", "successBg", "attentionBg", "severeBg", "dangerBg", "doneBg", "neutralBg"].map((k) => [k, "#123456"]),
  ) as never;
  it("marks live worktrees", () => {
    const w = { path: "/r/wt", name: "wt", branch: null, status: "SAFE", owner: { kind: "human", hint: "" } } as never;
    expect(topologyCode(snap({ worktrees: [w] }), { ...(palette as object), dark: false } as never, new Set(["/r/wt"]))).toContain("LIVE");
  });
});
