import { describe, expect, it } from "vitest";
import { parseAgent } from "./agent";

describe("parseAgent", () => {
  it("falls back to Claude Code for nothing, nonsense or an agent the app does not have", () => {
    for (const bad of [null, "", "{", '{"kind":"gemini"}', '{"kind":"toString"}']) expect(parseAgent(bad).kind).toBe("claude");
    expect(parseAgent('{"kind":"codex","models":{"codex":"m1"}}')).toEqual({ kind: "codex", models: { codex: "m1" } });
  });
});
