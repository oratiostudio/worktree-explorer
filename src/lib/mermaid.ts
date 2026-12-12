import mermaid from "mermaid";
import type { Snapshot } from "./types";
import { cssVar, isDarkNow } from "./theme";

export interface Palette {
  bg: string; fg: string; muted: string; border: string; surface: string;
  accent: string; success: string; attention: string; severe: string; danger: string; done: string; neutral: string;
  accentBg: string; successBg: string; attentionBg: string; severeBg: string; dangerBg: string; doneBg: string; neutralBg: string;
  dark: boolean;
}

/** Read the live Primer tokens so diagrams follow the active light/dark/dimmed theme. */
export function readPalette(): Palette {
  return {
    bg: cssVar("--bgColor-default", "#ffffff"),
    fg: cssVar("--fgColor-default", "#1f2328"),
    muted: cssVar("--fgColor-muted", "#59636e"),
    border: cssVar("--borderColor-default", "#d1d9e0"),
    surface: cssVar("--bgColor-muted", "#f6f8fa"),
    accent: cssVar("--fgColor-accent", "#0969da"),
    success: cssVar("--fgColor-success", "#1a7f37"),
    attention: cssVar("--fgColor-attention", "#9a6700"),
    severe: cssVar("--fgColor-severe", "#bc4c00"),
    danger: cssVar("--fgColor-danger", "#d1242f"),
    done: cssVar("--fgColor-done", "#8250df"),
    neutral: cssVar("--fgColor-muted", "#59636e"),
    accentBg: cssVar("--bgColor-accent-muted", "#ddf4ff"),
    successBg: cssVar("--bgColor-success-muted", "#dafbe1"),
    attentionBg: cssVar("--bgColor-attention-muted", "#fff8c5"),
    severeBg: cssVar("--bgColor-severe-muted", "#fff1e5"),
    dangerBg: cssVar("--bgColor-danger-muted", "#ffebe9"),
    doneBg: cssVar("--bgColor-done-muted", "#fbefff"),
    neutralBg: cssVar("--bgColor-neutral-muted", "#eaeef2"),
    dark: isDarkNow(),
  };
}

let seq = 0;

export async function renderMermaid(code: string, p: Palette): Promise<string> {
  mermaid.initialize({
    startOnLoad: false,
    securityLevel: "strict",
    theme: "base",
    fontFamily: cssVar("--fontStack-system", "system-ui"),
    themeVariables: {
      darkMode: p.dark,
      background: p.bg,
      primaryColor: p.surface,
      primaryTextColor: p.fg,
      primaryBorderColor: p.border,
      secondaryColor: p.surface,
      tertiaryColor: p.bg,
      lineColor: p.muted,
      textColor: p.fg,
      mainBkg: p.surface,
      nodeBorder: p.border,
      clusterBkg: p.bg,
      clusterBorder: p.border,
      edgeLabelBackground: p.bg,
      titleColor: p.fg,
      // gitGraph lanes + labels
      git0: p.accent, git1: p.success, git2: p.done, git3: p.attention,
      git4: p.severe, git5: p.danger, git6: p.neutral, git7: p.accent,
      gitBranchLabel0: p.bg, gitBranchLabel1: p.bg, gitBranchLabel2: p.bg, gitBranchLabel3: p.bg,
      gitBranchLabel4: p.bg, gitBranchLabel5: p.bg, gitBranchLabel6: p.bg, gitBranchLabel7: p.bg,
      commitLabelColor: p.fg, commitLabelBackground: p.surface,
      tagLabelColor: p.fg, tagLabelBackground: p.surface, tagLabelBorder: p.border,
    },
    flowchart: { curve: "basis", htmlLabels: true, nodeSpacing: 28, rankSpacing: 60 },
    gitGraph: { showCommitLabel: true, rotateCommitLabel: true, mainBranchName: "main" },
  });
  const { svg } = await mermaid.render(`mmd-${++seq}`, code);
  return svg;
}

// ------------------------------------------------------------ generators ----

export const esc = (s: string, max = 34) => {
  const cps = Array.from(s); // code points, so an emoji is never split into a lone surrogate
  const t = cps.length > max ? cps.slice(0, max - 1).join("") + "…" : s;
  return t.replace(/["<>`#]/g, "'").replace(/\n/g, " ");
};

const classFor: Record<string, string> = {
  SAFE: "ok", "NEEDS COMMIT": "warn", "NEEDS PUSH": "warn", "NEEDS MERGE": "done", ABANDONED: "dead", CONFLICTED: "bad",
};
const branchClass: Record<string, string> = {
  default: "repo", merged: "ok", ahead: "info", diverged: "sev", gone: "warn", abandoned: "dead",
};

/** repo → worktrees → branches → origin, coloured by classifier status. */
export function topologyCode(s: Snapshot, p: Palette, live: Set<string> = new Set()): string {
  const L: string[] = ["flowchart LR"];
  const cls = (name: string, fill: string, stroke: string, color: string) =>
    L.push(`  classDef ${name} fill:${fill},stroke:${stroke},color:${color},stroke-width:1.5px`);
  cls("repo", p.accentBg, p.accent, p.fg);
  cls("ok", p.successBg, p.success, p.fg);
  cls("warn", p.attentionBg, p.attention, p.fg);
  cls("sev", p.severeBg, p.severe, p.fg);
  cls("bad", p.dangerBg, p.danger, p.fg);
  cls("done", p.doneBg, p.done, p.fg);
  cls("dead", p.neutralBg, p.neutral, p.muted);
  cls("info", p.surface, p.accent, p.fg);
  cls("remote", p.surface, p.border, p.fg);

  L.push(`  repo["<b>${esc(s.name)}</b><br/>base ${esc(s.base)}"]:::repo`);
  L.push(`  origin(("origin")):::remote`);

  const branchIds = new Map<string, string>();
  s.worktrees.forEach((w, i) => {
    const owner = w.owner.kind === "agent" ? " · agent" : w.owner.kind === "assisted" ? " · assisted" : "";
    const dot = live.has(w.path) ? "● LIVE · " : "";
    L.push(`  w${i}["<b>${esc(w.name, 30)}</b><br/>${dot}${w.status}${owner}"]:::${classFor[w.status] ?? "dead"}`);
    L.push(`  repo --- w${i}`);
  });
  const shown = s.branches.filter((b) => !b.isDefault);
  const withWt = shown.filter((b) => b.worktree);
  const noWt = shown.filter((b) => !b.worktree).slice(0, 14);
  [...withWt, ...noWt].forEach((b, i) => {
    branchIds.set(b.name, `b${i}`);
    const stat = `${b.status}${b.aheadMain ? ` · ↑${b.aheadMain}` : ""}${b.behindMain ? ` ↓${b.behindMain}` : ""}`;
    L.push(`  b${i}("${esc(b.name, 38)}<br/>${stat}"):::${branchClass[b.status] ?? "info"}`);
    if (b.upstream && !b.upstreamGone) L.push(`  b${i} -.-> origin`);
  });
  s.worktrees.forEach((w, i) => {
    const id = w.branch ? branchIds.get(w.branch) : undefined;
    if (id) L.push(`  w${i} ==> ${id}`);
    else if (w.branch === s.defaultBranch) L.push(`  w${i} ==> repo`);
  });
  const hidden = shown.filter((b) => !b.worktree).length - noWt.length;
  const remoteOnly = s.remoteBranches.filter((r) => !r.hasLocal && !r.merged).length;
  if (hidden > 0) L.push(`  more["+${hidden} more local branches"]:::dead`, `  repo --- more`);
  if (remoteOnly > 0) L.push(`  ro["${remoteOnly} remote-only branches<br/>not on this machine"]:::warn`, `  origin -.-> ro`);
  return L.join("\n");
}

export const gid = (s: string) => s.replace(/[^A-Za-z0-9_./-]/g, "-");

/** Condensed history: last commits on the default branch plus each unmerged branch's fork and tip. */
export function gitGraphCode(s: Snapshot): string {
  const g = s.graph;
  const L: string[] = ["---", "config:", "  gitGraph:", `    mainBranchName: "${gid(s.defaultBranch)}"`, "---", "gitGraph"];
  const main = gid(s.defaultBranch);
  const used = new Set<string>();
  // different names can sanitise to the same id (e.g. "feat x" / "feat-x", or two non-ASCII names)
  const names = new Set<string>([main]);
  const branchId = (n: string) => { let k = gid(n) || "branch", i = 2; while (names.has(k)) k = `${gid(n) || "branch"}-${i++}`; names.add(k); return k; };
  const uid = (sha: string) => { let k = sha, n = 1; while (used.has(k)) k = `${sha}-${n++}`; used.add(k); return k; };
  g.main.forEach((c, i) => {
    L.push(`  commit id: "${uid(c.sha)}"`);
    for (const b of g.branches.filter((b) => b.forkIndex === i)) {
      L.push(`  branch "${branchId(b.name)}"`);
      b.commits.forEach((c2) => L.push(`  commit id: "${uid(c2.sha)}"`));
      if (b.ahead > b.commits.length) L.push(`  commit id: "${uid(`+${b.ahead - b.commits.length} more`)}" type: HIGHLIGHT`);
      L.push(`  checkout "${main}"`);
    }
  });
  return L.join("\n");
}
