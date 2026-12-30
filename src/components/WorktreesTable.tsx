import { useEffect, useState } from "react";
import { Button } from "@primer/react";
import type { Proc, Snapshot } from "../lib/types";
import { timeAgo, shortPath } from "../lib/format";
import { AheadBehind, BranchChip, LiveBadge, OwnerBadge, StatusLabel, hasAgent, wtVariant } from "./ui";
import { api, isDesktop } from "../lib/api";

export function WorktreesTable({ snap, home, activity, onRefresh }: { snap: Snapshot; home: string; activity: Record<string, Proc[]>; onRefresh: () => void }) {
  const [pulling, setPulling] = useState<string | null>(null);
  const [result, setResult] = useState<{ ok: boolean; text: string } | null>(null);
  const [canCheck, setCanCheck] = useState(true);
  const [ack, setAck] = useState(false);
  useEffect(() => { api.processCheckAvailable().then(setCanCheck).catch(() => setCanCheck(false)); }, []);
  const pull = async (path: string) => {
    setPulling(path); setResult(null);
    try {
      const r = await api.pullWorktree(snap.path, path, !canCheck && ack);
      setResult({ ok: r.ok, text: r.undo ? `${r.message}\nUndo: ${r.undo}` : r.message });
      if (r.ok) onRefresh();
    } catch (e) { setResult({ ok: false, text: String(e) }); }
    finally { setPulling(null); setAck(false); }
  };
  const order = ["CONFLICTED", "NEEDS COMMIT", "NEEDS PUSH", "NEEDS MERGE", "ABANDONED", "SAFE"];
  const rows = [...snap.worktrees].sort((a, b) => Number(b.isMain === false) - Number(a.isMain === false) || order.indexOf(a.status) - order.indexOf(b.status));
  return (
    <>
    {result && <div className={`flash ${result.ok ? "info" : "warn"}`} style={{ whiteSpace: "pre-wrap" }}>{result.text}</div>}
    {!canCheck && (
      <label className="flash warn" style={{ display: "block" }}>
        <input type="checkbox" checked={ack} onChange={(e) => setAck(e.target.checked)} /> Running programs can't be detected here. Nothing is using the worktree I pull.
      </label>
    )}
    <div className="tbl-wrap">
      <table className="tbl">
        <thead><tr><th>Worktree</th><th>Branch</th><th>Status</th><th>Working on it</th><th>Active now</th><th>Changes</th><th>vs upstream</th><th>Last commit</th><th></th></tr></thead>
        <tbody>
          {rows.map((w) => {
            const d = w.dirty;
            return (
              <tr key={w.path}>
                <td>
                  <div className="cell-name">{w.isMain ? `${w.name} (main checkout)` : w.name}</div>
                  <div className="path">{shortPath(w.path, home)}</div>
                </td>
                <td>{w.branch ? <BranchChip name={w.branch} /> : <span className="muted">detached @ {w.head}</span>}</td>
                <td>
                  <StatusLabel text={w.status} variant={wtVariant[w.status]} />
                  {w.reasons.map((r, i) => <div key={i} className={`reason ${w.status !== "SAFE" ? "warn" : ""}`}>{r}</div>)}
                </td>
                <td>
                  <OwnerBadge owner={hasAgent(activity[w.path]) ? { kind: "agent", hint: "an agent is running here now" } : w.owner} />
                  <div className="reason">{hasAgent(activity[w.path]) ? "agent process running here" : w.owner.hint}</div>
                </td>
                <td><LiveBadge procs={activity[w.path]} /></td>
                <td className="mono">
                  {d.conflicted + d.staged + d.modified + d.untracked === 0 ? <span className="muted">clean</span> : (
                    <>{d.conflicted > 0 && <div className="num-down">{d.conflicted} conflicted</div>}
                      {d.staged > 0 && <div>{d.staged} staged</div>}{d.modified > 0 && <div>{d.modified} modified</div>}{d.untracked > 0 && <div>{d.untracked} untracked</div>}</>
                  )}
                </td>
                <td><AheadBehind ahead={w.ahead} behind={w.behind} />{!w.hasUpstream && w.branch && <div className="reason">no upstream</div>}</td>
                <td>
                  <div>{timeAgo(w.lastCommitTs, snap.now)}</div>
                  <div className="sub" title={w.lastSubject}>{w.lastAuthor}</div>
                </td>
                <td>
                  {w.branch && w.hasUpstream && !w.upstreamGone && !w.missing && (
                    <Button size="small" onClick={() => pull(w.path)} disabled={!isDesktop || pulling !== null || (!canCheck && !ack)} title="Fetch, then fast-forward only">
                      {pulling === w.path ? "Pulling…" : "Pull"}
                    </Button>
                  )}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
    </>
  );
}
