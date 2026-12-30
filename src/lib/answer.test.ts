import { describe, expect, it } from "vitest";
import { blocks, splitAnswer } from "./answer";

const repos = [{ name: "app", path: "/a/app" }, { name: "twin", path: "/a/twin" }, { name: "twin", path: "/b/twin" }];

describe("splitAnswer", () => {
  it("turns BUTTON lines into buttons and drops them from the text", () => {
    expect(splitAnswer("Check it.\n\nBUTTON: cleanup app\n`BUTTON: overview`", repos)).toEqual({
      text: "Check it.",
      actions: [{ screen: "cleanup", repo: "app", path: "/a/app" }, { screen: "overview", repo: null, path: null }],
    });
  });

  it("gives no button for an unknown screen, an unknown or ambiguous repository, or a repeat", () => {
    const r = splitAnswer("BUTTON: delete app\nBUTTON: cleanup other\nBUTTON: cleanup twin\nBUTTON: cleanup\nBUTTON: branches app\nBUTTON: branches app", repos);
    expect(r).toEqual({ text: "", actions: [{ screen: "branches", repo: "app", path: "/a/app" }] });
  });

  it("gives at most three buttons", () => {
    expect(splitAnswer("BUTTON: overview\nBUTTON: cleanup app\nBUTTON: branches app\nBUTTON: compare app", repos).actions).toHaveLength(3);
  });
});

describe("blocks", () => {
  it("reads bold, code, lists and headings, and leaves markup as text", () => {
    expect(blocks("## Next\n**Start** with `app`.\n\n- one\n- two\n1. first\n<b>x</b>")).toEqual([
      { kind: "p", spans: [{ kind: "bold", text: "Next" }] },
      { kind: "p", spans: [{ kind: "bold", text: "Start" }, { kind: "text", text: " with " }, { kind: "code", text: "app" }, { kind: "text", text: "." }] },
      { kind: "ul", items: [[{ kind: "text", text: "one" }], [{ kind: "text", text: "two" }]] },
      { kind: "ol", items: [[{ kind: "text", text: "first" }]], start: 1 },
      { kind: "p", spans: [{ kind: "text", text: "<b>x</b>" }] },
    ]);
  });

  it("keeps the number a list starts at, so a list split by bullets does not count from 1 again", () => {
    expect(blocks("2. then").map((b) => b.kind === "ol" && b.start)).toEqual([2]);
  });
});
