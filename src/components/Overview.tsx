import { Button, Spinner, TextInput } from "@primer/react";
import { FileDirectoryIcon, FileDirectoryOpenFillIcon, PlusIcon, SyncIcon, XIcon } from "@primer/octicons-react";
import type { Proc, RepoRef } from "../lib/types";
import type { RepoState } from "../lib/useRepos";
import { Score, hasAgent } from "./ui";
import { shortPath } from "../lib/format";
import { DeepScan, type useDeepScan } from "./DeepScan";
import { normPath } from "../lib/useRepos";
import { planData, repoSummary } from "../lib/screen";
import { useScreenData } from "../lib/screenContext";

export function Overview(p: {
  repos: RepoRef[]; states: Record<string, RepoState>; activity: Record<string, Proc[]>; home: string; root: string;
  manual: string[]; onChooseRoot: () => void; onRemove: (path: string) => void; onScan: () => void; onAdd: () => void; onOpen: (path: string) => void; scanning: boolean; scanError: string | null;
  deepScan: ReturnType<typeof useDeepScan>;
}) {
  const all = Object.values(p.states).map((s) => s.data).filter(Boolean);
  const totals = {
    wt: all.reduce((n, s) => n + s!.worktrees.length, 0),
    attn: all.reduce((n, s) => n + s!.worktrees.filter((w) => ["NEEDS COMMIT", "NEEDS PUSH", "CONFLICTED", "NEEDS MERGE"].includes(w.status)).length, 0),
    abandoned: all.reduce((n, s) => n + s!.worktrees.filter((w) => w.status === "ABANDONED").length, 0),
    del: all.reduce((n, s) => n + s!.branches.filter((b) => b.action === "Delete").length, 0),
    live: all.reduce((n, s) => n + s!.worktrees.filter((w) => hasAgent(p.activity[w.path])).length, 0),
  };
  useScreenData("screen", {
    screen: "overview",
    totals: { repositories: p.repos.length, worktrees: totals.wt, agentsRunning: totals.live, holdUnprotectedWork: totals.attn, abandonedWorktrees: totals.abandoned, mergedBranchesToDelete: totals.del },
    scanning: p.scanning, scanFailed: !!p.scanError,
    repositories: p.repos.map((r) => repoSummary(r.name, p.states[r.path]?.data, p.activity, !!p.states[r.path]?.error)),
    deepScan: p.deepScan.results.map((r) => ({ repository: r.repo.name, scannedTs: r.at, failed: !!r.error, result: r.plan ? planData(r.plan, r.explained) : null })),
  });
  return (
    <>
      <div className="page-title"><h2>All repositories</h2></div>
      <div className="page-sub">Quick state of every repo, its worktrees, and who is working in them.</div>
      <div className="toolbar">
        <TextInput leadingVisual={FileDirectoryOpenFillIcon} aria-label="Scan root" value={p.root} readOnly onClick={p.onChooseRoot} style={{ width: 340, cursor: "pointer" }} />
        <Button onClick={p.onChooseRoot} disabled={p.scanning}>Browse…</Button>
        <Button leadingVisual={SyncIcon} onClick={p.onScan} disabled={p.scanning}>{p.scanning ? "Scanning…" : "Rescan"}</Button>
        <Button leadingVisual={PlusIcon} onClick={p.onAdd}>Add repo…</Button>
      </div>
      {p.scanError && <div className="flash err">{p.scanError}</div>}
      <div className="stats">
        <div className="stat"><div className="v">{p.repos.length}</div><div className="l">repositories</div></div>
        <div className="stat"><div className="v">{totals.wt}</div><div className="l">worktrees</div></div>
        <div className="stat"><div className="v" style={{ color: totals.live ? "var(--fgColor-success)" : undefined }}>{totals.live}</div><div className="l">agents running now</div></div>
        <div className="stat"><div className="v" style={{ color: totals.attn ? "var(--fgColor-attention)" : undefined }}>{totals.attn}</div><div className="l">hold unprotected work</div></div>
        <div className="stat"><div className="v">{totals.abandoned}</div><div className="l">abandoned worktrees</div></div>
        <div className="stat"><div className="v">{totals.del}</div><div className="l">merged branches to delete</div></div>
      </div>
      {p.repos.length === 0 && !p.scanning && <div className="empty">No repositories found under {p.root}. Browse to another folder or add a repo.</div>}
      {p.repos.length > 0 && <DeepScan scan={p.deepScan} repos={p.repos} onOpen={p.onOpen} />}
      <div className="cards">
        {p.repos.map((r) => {
          const st = p.states[r.path];
          const d = st?.data;
          const count = (s: string) => d?.worktrees.filter((w) => w.status === s).length ?? 0;
          const agents = d?.worktrees.filter((w) => w.owner.kind === "agent" || w.owner.kind === "assisted").length ?? 0;
          const live = d?.worktrees.filter((w) => hasAgent(p.activity[w.path])).length ?? 0;
          const removable = p.manual.includes(normPath(r.path));
          return (
            <div key={r.path} style={{ position: "relative", display: "flex" }}>
            <button className="card" style={{ flex: 1 }} onClick={() => p.onOpen(r.path)}>
              <div className="top"><FileDirectoryIcon size={16} /><span className="name">{r.name}</span>{st?.loading && !d ? <Spinner size="small" /> : <Score value={d ? d.health.score : null} />}</div>
              <div className="sub muted mono" style={{ fontSize: 12 }}>{shortPath(r.path, p.home)}{r.viaWorktree ? " · found via worktree" : ""}</div>
              {st?.error && <div className="error">{st.error}</div>}
              {!d && !st?.error && <div className="loading">Reading git state…</div>}
              {d && (
                <div className="chips">
                  <span className="muted">{d.worktrees.length} worktree{d.worktrees.length === 1 ? "" : "s"} · {d.branches.length} branches</span>
                  {count("NEEDS COMMIT") > 0 && <Chip v="attention" t={`${count("NEEDS COMMIT")} uncommitted`} />}
                  {count("NEEDS PUSH") > 0 && <Chip v="attention" t={`${count("NEEDS PUSH")} unpushed`} />}
                  {count("NEEDS MERGE") > 0 && <Chip v="done" t={`${count("NEEDS MERGE")} to merge`} />}
                  {count("CONFLICTED") > 0 && <Chip v="danger" t={`${count("CONFLICTED")} conflicted`} />}
                  {count("ABANDONED") > 0 && <Chip v="muted" t={`${count("ABANDONED")} abandoned`} />}
                  {live > 0 && <Chip v="success" t={`● ${live} agent${live === 1 ? "" : "s"} running`} />}
                  {agents > 0 && <Chip v="done" t={`${agents} agent-driven`} />}
                  {d.worktrees.every((w) => w.status === "SAFE") && <Chip v="success" t="all clear" />}
                </div>
              )}
            </button>
            {removable && (
              <button type="button" className="card-remove" aria-label={`Remove ${r.name} from the list`} title="Remove from the list (the folder is not touched)"
                onClick={() => p.onRemove(r.path)}>
                <XIcon size={14} />
              </button>
            )}
            </div>
          );
        })}
      </div>
    </>
  );
}

function Chip({ v, t }: { v: "attention" | "done" | "danger" | "muted" | "success"; t: string }) {
  const bg = v === "muted" ? "neutral" : v;
  return <span style={{ fontSize: 12, padding: "0 8px", borderRadius: 12, border: "1px solid var(--borderColor-default)", color: `var(--fgColor-${v})`, background: `var(--bgColor-${bg}-muted)` }}>{t}</span>;
}
