import { describe, expect, it } from "vitest";
import { DEFAULT_CLI, missingMessage, resolveCli, type Probe } from "./resolve";
import { assetFor } from "./release";

const probe = (over: Partial<Probe> = {}): Probe => ({
  configured: DEFAULT_CLI,
  managedFile: "/store/cli/v0.1.0/worktree-explorer-cli",
  managedWorks: async () => false,
  pathWorks: async () => false,
  ...over,
});

describe("resolveCli", () => {
  it("uses what the person configured, without probing", async () => {
    let probed = false;
    const r = await resolveCli(probe({ configured: "/opt/wt", managedWorks: async () => ((probed = true), true), pathWorks: async () => ((probed = true), true) }));
    expect(r).toEqual({ kind: "program", program: "/opt/wt" });
    expect(probed).toBe(false);
  });
  it("prefers our pinned download over a copy on the PATH", async () => {
    expect(await resolveCli(probe({ managedWorks: async () => true, pathWorks: async () => true }))).toEqual({ kind: "program", program: "/store/cli/v0.1.0/worktree-explorer-cli" });
  });
  it("falls back to the PATH, then reports it missing", async () => {
    expect(await resolveCli(probe({ pathWorks: async () => true }))).toEqual({ kind: "program", program: DEFAULT_CLI });
    expect(await resolveCli(probe())).toEqual({ kind: "missing" });
  });
  it("tells an unsupported platform to build from source", () => {
    expect(missingMessage(undefined, "linux", "arm64")).toMatch(/cargo build/);
    expect(missingMessage(assetFor("darwin", "arm64"), "darwin", "arm64")).toMatch(/Download Command-Line Tool/);
  });
});
