import { useCallback, useEffect, useState } from "react";
import { Button, UnderlineNav } from "@primer/react";
import { DownloadIcon, SyncIcon, RepoIcon, GitBranchIcon, FileDirectoryIcon, TrashIcon, WorkflowIcon, GitCommitIcon, DiffIcon } from "@primer/octicons-react";
import type { Proc, Snapshot } from "../lib/types";
import type { Icon } from "@primer/octicons-react";
import { repoData } from "../lib/screen";
import { useScreenData } from "../lib/screenContext";
import { gitGraphCode, topologyCode } from "../lib/mermaid";
import { timeAgo, shortPath } from "../lib/format";
import { Box, Score, hasAgent } from "./ui";
import { api, isDesktop } from "../lib/api";
import { WorktreesTable } from "./WorktreesTable";
import { BranchesTable } from "./BranchesTable";
import { CleanupTab } from "./CleanupTab";
import { CompareTab } from "./CompareTab";
import { MermaidView } from "./MermaidView";
import { useFixWithClaude } from "./FixWithClaude";

export type Tab = "worktrees" | "branches" | "compare" | "cleanup" | "topology" | "history";

const LEGEND: [string, string, string][] = [
  ["success", "SAFE / merged", ""], ["attention", "needs commit / push", ""], ["done", "needs merge", ""],
  ["danger", "conflicted", ""], ["muted", "abandoned / stale", ""],
];

export function RepoView({ snap, home, themeTick, loading, activity, onRefresh, want }: { /** A tab the chat asked for. */ want?: { tab: Tab }; snap: Snapshot; home: string; themeTick: number; loading: boolean; activity: Record<string, Proc[]>; onRefresh: () => void }) {
  const [fetching, setFetching] = useState(false);
  const [fetchMsg, setFetchMsg] = useState<string | null>(null);
  const doFetch = async () => {
    setFetching(true); setFetchMsg(null);
    try { const r = await api.fetchRepo(snap.path); setFetchMsg(r.message); if (r.ok) onRefresh(); }
    catch (e) { setFetchMsg(String(e)); }
    finally { setFetching(false); }
  };
  const claude = useFixWithClaude(snap.path, snap.name);
  const [tab, setTab] = useState<Tab>(want?.tab ?? "worktrees");
  useEffect(() => { if (want) setTab(want.tab); }, [want]);
  const wt = snap.worktrees;
  const attention = wt.filter((w) => ["NEEDS COMMIT", "NEEDS PUSH", "CONFLICTED", "NEEDS MERGE"].includes(w.status)).length;
  const agents = wt.filter((w) => w.owner.kind === "agent" || w.owner.kind === "assisted").length;
  const liveAgents = wt.filter((w) => hasAgent(activity[w.path])).length;
  const deletable = snap.branches.filter((b) => b.deletable && b.action === "Delete").length;
  const remoteOnly = snap.remoteBranches.filter((r) => !r.hasLocal).length;
  const fetchAge = snap.lastFetchTs ? snap.now - snap.lastFetchTs : null;
  const staleFetch = fetchAge === null || fetchAge > 2 * 86400;

  const liveSet = new Set(Object.keys(activity).filter((k) => wt.some((w) => w.path === k)));
  const liveKey = [...liveSet].sort().join("|");
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const topo = useCallback((p: Parameters<typeof topologyCode>[1]) => topologyCode(snap, p, liveSet), [snap, liveKey]);
  const hist = useCallback(() => (snap.graph.main.length ? gitGraphCode(snap) : null), [snap]);

  const data = repoData(snap, activity);
  // the lists of the tab being looked at; the headline numbers are on every tab
  const shown = tab === "worktrees" || tab === "compare" ? { branches: undefined, remoteOnlyBranches: undefined } : tab === "branches" ? { worktrees: undefined } : {};
  useScreenData("screen", { screen: "repository", tab, repository: { ...data, ...shown } });

  const nav = (t: Tab, label: string, icon: Icon, counter?: number) => (
    <UnderlineNav.Item aria-current={tab === t ? "page" : undefined} onSelect={(e) => { e.preventDefault(); setTab(t); }} icon={icon} counter={counter}>{label}</UnderlineNav.Item>
  );

  return (
    <>
      <div className="page-title">
        <RepoIcon size={24} /><h2>{snap.name}</h2><Score value={snap.health.score} />
        <span style={{ flex: 1 }} />
        {claude.buttons}
        <Button leadingVisual={DownloadIcon} onClick={doFetch} disabled={fetching || !isDesktop} title="git fetch --all --prune">{fetching ? "Fetching…" : "Fetch"}</Button>
        <Button leadingVisual={SyncIcon} onClick={onRefresh} disabled={loading}>{loading ? "Refreshing…" : "Refresh"}</Button>
      </div>
      <div className="page-sub">
        <span className="mono">{shortPath(snap.path, home)}</span> · default <code>{snap.base}</code>
        {snap.remoteUrl && <> · {snap.remoteUrl.replace(/^.*github\.com[:/]/, "").replace(/\.git$/, "")}</>}
        {" · "}origin last fetched {snap.lastFetchTs ? timeAgo(snap.lastFetchTs, snap.now) : "never"}
      </div>

      {claude.panel}
      {fetchMsg && <div className="flash info" style={{ whiteSpace: "pre-wrap" }}>{fetchMsg}</div>}
      {staleFetch && (
        <div className="flash warn">Remote refs may be out of date (last fetch {snap.lastFetchTs ? timeAgo(snap.lastFetchTs, snap.now) : "never"}). Run <code>git fetch --all --prune</code> in this repo so “merged” and “pushed” results are accurate.</div>
      )}

      <div className="stats">
        <div className="stat"><div className="v">{wt.length}</div><div className="l">worktrees</div></div>
        <div className="stat"><div className="v" style={{ color: attention ? "var(--fgColor-attention)" : undefined }}>{attention}</div><div className="l">hold unprotected / unmerged work</div></div>
        <div className="stat"><div className="v" style={{ color: liveAgents ? "var(--fgColor-success)" : undefined }}>{liveAgents}</div><div className="l">agents running now</div></div>
        <div className="stat"><div className="v">{agents}</div><div className="l">agent-driven worktrees</div></div>
        <div className="stat"><div className="v">{deletable}</div><div className="l">merged branches to delete</div></div>
        <div className="stat"><div className="v">{remoteOnly}</div><div className="l">remote-only branches</div></div>
        <div className="stat"><div className="v">{snap.stashes.length}</div><div className="l">stashes</div></div>
      </div>

      <div className="tabs">
        <UnderlineNav aria-label="Repository views">
          {nav("worktrees", "Worktrees", FileDirectoryIcon, wt.length)}
          {nav("branches", "Branches", GitBranchIcon, snap.branches.length)}
          {nav("compare", "Compare", DiffIcon)}
          {nav("cleanup", "Cleanup", TrashIcon)}
          {nav("topology", "Topology", WorkflowIcon)}
          {nav("history", "History", GitCommitIcon)}
        </UnderlineNav>
      </div>

      {tab === "worktrees" && (
        <>
          <Box title="Worktrees" icon={<FileDirectoryIcon size={16} />}><WorktreesTable snap={snap} home={home} activity={activity} onRefresh={onRefresh} /></Box>
          {snap.health.items.length > 0 && (
            <Box title={`Health score ${snap.health.score}/100`}><div className="box-body"><ul className="health-list">
              {snap.health.items.map((i) => <li key={i.label}><span>{i.label} <span className="muted">×{i.count}</span></span><span className="num-down mono">−{i.penalty}</span></li>)}
            </ul></div></Box>
          )}
        </>
      )}
      {tab === "branches" && <BranchesTable snap={snap} onChanged={onRefresh} />}
      {tab === "compare" && <CompareTab snap={snap} home={home} />}
      {tab === "cleanup" && <CleanupTab snap={snap} activity={activity} onChanged={onRefresh} />}
      {tab === "topology" && (
        <Box title="Repo → worktrees → branches → origin" icon={<WorkflowIcon size={16} />}>
          <MermaidView build={topo} themeTick={themeTick} empty="Nothing to draw." />
          <div className="legend">
            {LEGEND.map(([c, l]) => <span key={l}><span className="dot" style={{ background: `var(--bgColor-${c === "muted" ? "neutral" : c}-muted)`, borderColor: `var(--fgColor-${c})` }} />{l}</span>)}
            <span>thick arrow = checked out in worktree · dashed = has upstream on origin</span>
          </div>
        </Box>
      )}
      {tab === "history" && (
        <Box title={`Condensed history — last ${snap.graph.main.length} commits on ${snap.defaultBranch} + unmerged branches`} icon={<GitCommitIcon size={16} />}>
          <MermaidView build={hist} themeTick={themeTick} empty="No commits to draw." />
          <div className="legend">Only unmerged branches are drawn, at their fork point, with up to 3 commits each. Mermaid’s gitGraph is chronological, so this is a summary — see Topology for worktrees.{snap.graph.branches.some((b) => b.older) && " Branches that forked before the commits shown are drawn at the left edge."}</div>
        </Box>
      )}
    </>
  );
}
