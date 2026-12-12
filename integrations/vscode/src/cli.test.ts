import { describe, expect, it } from "vitest";
import { cliOk, run } from "./cli";

describe("cliOk", () => {
  it("accepts a bare name or an absolute path", () => {
    expect(cliOk("worktree-explorer-cli")).toBe(true);
    expect(cliOk(process.execPath)).toBe(true);
  });
  it("refuses anything that could add arguments or run something else", () => {
    for (const bad of ["", "./cli", "../cli", "cli --flag", "cli; rm -rf ~", "$(evil)", "a b", "sub/cli"]) expect(cliOk(bad)).toBe(false);
  });
});

describe("run", () => {
  it("returns stdout", async () => {
    expect((await run(process.execPath, ["-e", "console.log('[1]')"])).trim()).toBe("[1]");
  });
  it("reports a missing program in plain words", async () => {
    await expect(run("definitely-not-installed-xyz", [])).rejects.toThrow(/Cannot find/);
  });
  it("reports the first line of stderr when the program fails", async () => {
    await expect(run(process.execPath, ["-e", "console.error('boom\\nmore');process.exit(2)"])).rejects.toThrow("boom");
  });
  it("refuses a program path the setting rules out", async () => {
    await expect(run("./x", [])).rejects.toThrow(/command name or an absolute path/);
  });
});
