import { Button, Spinner, TextInput } from "@primer/react";
import { FileDirectoryIcon, FileDirectoryOpenFillIcon, PlusIcon, SyncIcon } from "@primer/octicons-react";
import type { Proc, RepoRef } from "../lib/types";
import type { RepoState } from "../lib/useRepos";
import { Score, hasAgent } from "./ui";
import { shortPath } from "../lib/format";

export function Overview(p: {
  repos: RepoRef[]; states: Record<string, RepoState>; activity: Record<string, Proc[]>; home: string; root: string;
  onRoot: (v: string) => void; onScan: () => void; onAdd: () => void; onOpen: (path: string) => void; scanning: boolean; scanError: string | null;
}) {
  const all = Object.values(p.states).map((s) => s.data).filter(Boolean);
  const totals = {
    wt: all.reduce((n, s) => n + s!.worktrees.length, 0),
    attn: all.reduce((n, s) => n + s!.worktrees.filter((w) => ["NEEDS COMMIT", "NEEDS PUSH", "CONFLICTED", "NEEDS MERGE"].includes(w.status)).length, 0),
    abandoned: all.reduce((n, s) => n + s!.worktrees.filter((w) => w.status === "ABANDONED").length, 0),
    del: all.reduce((n, s) => n + s!.branches.filter((b) => b.action === "Delete").length, 0),
    live: all.reduce((n, s) => n + s!.worktrees.filter((w) => hasAgent(p.activity[w.path])).length, 0),
  };
  return (
    <>
      <div className="page-title"><h2>All repositories</h2></div>
      <div className="page-sub">Quick state of every repo, its worktrees, and who is working in them.</div>
      <div className="toolbar">
        <TextInput leadingVisual={FileDirectoryOpenFillIcon} aria-label="Scan root" value={p.root} onChange={(e) => p.onRoot(e.target.value)} style={{ width: 340 }} />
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
      {p.repos.length === 0 && !p.scanning && <div className="empty">No repositories found under {p.root}. Change the scan root or add one.</div>}
      <div className="cards">
        {p.repos.map((r) => {
          const st = p.states[r.path];
          const d = st?.data;
          const count = (s: string) => d?.worktrees.filter((w) => w.status === s).length ?? 0;
          const agents = d?.worktrees.filter((w) => w.owner.kind === "agent" || w.owner.kind === "assisted").length ?? 0;
          const live = d?.worktrees.filter((w) => hasAgent(p.activity[w.path])).length ?? 0;
          return (
            <button key={r.path} className="card" onClick={() => p.onOpen(r.path)}>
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
