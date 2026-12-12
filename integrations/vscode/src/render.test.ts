import { describe, expect, it } from "vitest";
import { esc, openable, render } from "./render";
import type { Snapshot } from "./types";

const snap = (over: Partial<Snapshot> = {}): Snapshot => ({
  path: "/r/demo", name: "demo", defaultBranch: "main", health: { score: 90 },
  worktrees: [
    { path: "/r/demo", name: "demo", branch: "main", isMain: true, missing: false, status: "SAFE", reasons: [], owner: { kind: "human", hint: "" } },
    { path: "/w/gone", name: "gone", branch: "x", isMain: false, missing: true, status: "ABANDONED", reasons: ["folder missing"], owner: { kind: "unknown", hint: "" } },
  ],
  branches: [{ name: "main", status: "default", action: "Keep", rationale: "", isDefault: true, worktree: null }],
  ...over,
});

describe("render", () => {
  it("escapes every string it prints", () => {
    expect(esc(`<img src=x onerror="a">&'`)).toBe("&lt;img src=x onerror=&quot;a&quot;&gt;&amp;&#39;");
    const html = render({ snapshots: [snap({ name: "<script>alert(1)</script>" })], errors: ["<b>bad</b>"] }, "N", "csp:");
    expect(html).not.toContain("<script>alert(1)");
    expect(html).not.toContain("<b>bad</b>");
  });
  it("sets a CSP that allows only the nonce'd script", () => {
    const html = render({ snapshots: [], errors: [] }, "NONCE", "csp:");
    expect(html).toContain("default-src 'none'");
    expect(html).toContain("script-src 'nonce-NONCE'");
    expect(html).toContain('<script nonce="NONCE">');
  });
  it("numbers Open buttons by the list the host keeps, and skips missing folders", () => {
    const s = snap();
    expect(openable([s])).toEqual(["/r/demo"]);
    const html = render({ snapshots: [s], errors: [] }, "N", "csp:");
    expect(html.match(/data-open="/g)).toHaveLength(1);
    expect(html).not.toContain("/w/gone\" "); // path never becomes an attribute value
  });
  it("shows errors and an empty message", () => {
    expect(render({ snapshots: [], errors: ["boom"] }, "N", "c")).toContain("boom");
    expect(render({ snapshots: [], errors: [] }, "N", "c")).toContain("No repositories found");
  });
});
