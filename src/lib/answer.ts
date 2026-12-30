// What the chat box does with Claude's answer: a little Markdown, and `BUTTON:` lines that become buttons. A button only opens a screen of the
// app; anything that changes a repository is still pressed and confirmed there. The line format is described to Claude in src-tauri/src/ask.rs.

export const SCREENS = ["overview", "worktrees", "branches", "compare", "cleanup"] as const;
export type Screen = (typeof SCREENS)[number];
export interface Action { screen: Screen; /** Null for the overview. */ repo: string | null }

const LABELS: Record<Screen, string> = {
  overview: "Go to Overview (Deep scan)", worktrees: "Open Worktrees", branches: "Open Branches", compare: "Open Compare", cleanup: "Open Cleanup (Verify)",
};
export const actionLabel = (a: Action) => (a.repo === null ? LABELS[a.screen] : `${LABELS[a.screen]}: ${a.repo}`);

const MAX_ACTIONS = 3;

/** The answer without its `BUTTON:` lines, and the buttons they name. A line naming an unknown screen or repository gives no button. */
export function splitAnswer(answer: string, repos: { name: string; path: string }[]): { text: string; actions: (Action & { path: string | null })[] } {
  const text: string[] = [];
  const actions: (Action & { path: string | null })[] = [];
  for (const line of answer.split("\n")) {
    const m = /^\s*(?:[-*]\s+)?[*`]*BUTTON:\s*(.*?)[*`]*\s*$/.exec(line);
    if (!m) { text.push(line); continue; }
    const [screen, ...rest] = m[1].split(/\s+/);
    if (!(SCREENS as readonly string[]).includes(screen)) continue;
    const name = screen === "overview" ? null : rest.join(" ").replace(/^`|`$/g, "");
    const named = name === null ? [] : repos.filter((r) => r.name === name);
    // two repositories with one name: no way to tell which is meant
    if (name !== null && named.length !== 1) continue;
    const path = name === null ? null : named[0].path;
    if (actions.length < MAX_ACTIONS && !actions.some((a) => a.screen === screen && a.path === path)) actions.push({ screen: screen as Screen, repo: name, path });
  }
  return { text: text.join("\n").trim(), actions };
}

export interface Span { kind: "text" | "bold" | "code"; text: string }
export type Block = { kind: "p"; spans: Span[] } | { kind: "ul"; items: Span[][] } | { kind: "ol"; items: Span[][]; /** The first number, as written. */ start: number };

export function spans(line: string): Span[] {
  return line.split(/(`[^`]+`|\*\*.+?\*\*)/).filter(Boolean).map((part): Span => {
    if (part.length > 2 && part.startsWith("`") && part.endsWith("`")) return { kind: "code", text: part.slice(1, -1) };
    if (part.length > 4 && part.startsWith("**") && part.endsWith("**")) return { kind: "bold", text: part.slice(2, -2).replace(/`/g, "") };
    return { kind: "text", text: part };
  });
}

/** Paragraphs and lists; a heading is shown in bold. Anything else stays as written. */
export function blocks(text: string): Block[] {
  const out: Block[] = [];
  for (const line of text.split("\n")) {
    const bullet = /^\s*[-*]\s+(.*)$/.exec(line);
    const numbered = /^\s*(\d+)[.)]\s+(.*)$/.exec(line);
    if (bullet || numbered) {
      const kind = bullet ? "ul" : "ol";
      const item = spans(bullet ? bullet[1] : numbered![2]);
      const last = out[out.length - 1];
      if (last?.kind === kind) last.items.push(item);
      else out.push(bullet ? { kind: "ul", items: [item] } : { kind: "ol", items: [item], start: Number(numbered![1]) });
    } else if (line.trim()) {
      const heading = /^#{1,6}\s+(.*)$/.exec(line);
      out.push({ kind: "p", spans: heading ? [{ kind: "bold", text: heading[1] }] : spans(line) });
    }
  }
  return out;
}
