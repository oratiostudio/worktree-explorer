import { describe, expect, it } from "vitest";
import { allAssets, assetFor, CLI_VERSION, names, urlFor } from "./release";

describe("release pins", () => {
  it("maps the platforms the release ships, and nothing else", () => {
    expect(assetFor("darwin", "arm64")?.target).toBe("aarch64-apple-darwin");
    expect(assetFor("darwin", "x64")?.target).toBe("x86_64-apple-darwin");
    expect(assetFor("linux", "x64")?.target).toBe("x86_64-unknown-linux-gnu");
    expect(assetFor("win32", "x64")?.ext).toBe("zip");
    expect(assetFor("win32", "arm64")).toBeUndefined();
    expect(assetFor("linux", "arm64")).toBeUndefined();
  });
  it("builds the release URL and names the way the release workflow does", () => {
    const a = assetFor("darwin", "arm64")!;
    expect(names(a)).toEqual({ archive: `worktree-explorer-cli-v${CLI_VERSION}-aarch64-apple-darwin.tar.gz`, dir: `worktree-explorer-cli-v${CLI_VERSION}-aarch64-apple-darwin` });
    expect(urlFor(a)).toBe(`https://github.com/oratiostudio/worktree-explorer/releases/download/v${CLI_VERSION}/worktree-explorer-cli-v${CLI_VERSION}-aarch64-apple-darwin.tar.gz`);
  });
  it("pins a real-looking SHA-256 for every file", () => {
    for (const a of allAssets()) expect(a.sha256).toMatch(/^[0-9a-f]{64}$/);
    expect(new Set(allAssets().map((a) => a.sha256)).size).toBe(allAssets().length);
  });
  it("only ever downloads over https from the project's own release", () => {
    for (const a of allAssets()) expect(urlFor(a).startsWith("https://github.com/oratiostudio/worktree-explorer/releases/download/")).toBe(true);
  });
});
