import { useState } from "react";
import { SegmentedControl } from "@primer/react";
import type { Snapshot } from "../lib/types";
import { timeAgo } from "../lib/format";
import { Box, AheadBehind, BranchChip, StatusLabel, actionVariant, branchVariant } from "./ui";
import { GoneBranchButton } from "./GoneBranchButton";
import { GitBranchIcon, CloudIcon, StackIcon } from "@primer/octicons-react";

type Filter = "all" | "delete" | "unmerged";

export function BranchesTable({ snap, onChanged }: { snap: Snapshot; onChanged: () => void }) {
  const [filter, setFilter] = useState<Filter>("all");
  const [openProof, setOpenProof] = useState<string | null>(null);
  const rows = snap.branches.filter((b) =>
    filter === "all" ? true : filter === "delete" ? b.deletable : !b.merged && !b.patchEquivalent && !b.isDefault);
  const remoteOnly = snap.remoteBranches.filter((r) => !r.hasLocal);

  return (
    <>
      <Box title="Local branches" icon={<GitBranchIcon size={16} />} right={
        <SegmentedControl aria-label="Filter branches" size="small" onChange={(i) => setFilter((["all", "delete", "unmerged"] as Filter[])[i])}>
          <SegmentedControl.Button defaultSelected>{`All (${snap.branches.length})`}</SegmentedControl.Button>
          <SegmentedControl.Button>{`Deletable (${snap.branches.filter((b) => b.deletable).length})`}</SegmentedControl.Button>
          <SegmentedControl.Button>Unmerged</SegmentedControl.Button>
        </SegmentedControl>
      }>
        {rows.length === 0 ? <div className="empty">No branches match this filter.</div> : (
          <div className="tbl-wrap">
            <table className="tbl">
              <thead><tr><th>Branch</th><th>Status</th><th>vs {snap.base}</th><th>Upstream</th><th>Last commit</th><th>Recommended</th></tr></thead>
              <tbody>
                {rows.map((b) => (
                  <tr key={b.name}>
                    <td><BranchChip name={b.name} />{b.worktree && <div className="reason">worktree: {b.worktree.split("/").pop()}</div>}</td>
                    <td><StatusLabel text={b.status} variant={branchVariant[b.status]} /></td>
                    <td><AheadBehind ahead={b.aheadMain} behind={b.behindMain} /></td>
                    <td>
                      {b.upstream ? <><span className="mono">{b.upstream}</span>{b.upstreamGone && <div className="reason warn">deleted on remote</div>}
                        {!b.upstreamGone && b.aheadUpstream > 0 && <div className="reason warn">{b.aheadUpstream} unpushed</div>}</> : <span className="muted">none</span>}
                    </td>
                    <td><div>{timeAgo(b.lastCommitTs, snap.now)}</div><div className="sub">{b.author}</div></td>
                    <td>
                      <StatusLabel text={b.action} variant={actionVariant[b.action]} />
                      <div className="reason">{b.rationale}</div>
                      <GoneBranchButton snap={snap} branch={b} onChanged={onChanged} />
                      {b.proof.length > 0 && (
                        <button className="navitem" style={{ width: "auto", padding: "0 0", color: "var(--fgColor-accent)", fontSize: 12 }}
                          onClick={() => setOpenProof(openProof === b.name ? null : b.name)}>
                          {openProof === b.name ? "hide proof" : "show proof"}
                        </button>
                      )}
                      {openProof === b.name && <ul className="reason" style={{ margin: "4px 0 0", paddingLeft: 16 }}>{b.proof.map((p, i) => <li key={i}>{p}</li>)}</ul>}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Box>

      <Box title={`Remote-only branches (${remoteOnly.length})`} icon={<CloudIcon size={16} />}
        right={<span className="muted" style={{ fontWeight: 400 }}>on origin, no local copy — often work from another machine</span>}>
        {remoteOnly.length === 0 ? <div className="empty">Every remote branch has a local copy.</div> : (
          <div className="tbl-wrap"><table className="tbl">
            <thead><tr><th>Branch</th><th>vs {snap.base}</th><th>Last commit</th><th>Note</th></tr></thead>
            <tbody>{remoteOnly.map((r) => (
              <tr key={r.name}><td><BranchChip name={`origin/${r.name}`} /></td><td><AheadBehind ahead={r.aheadMain} behind={r.behindMain} /></td>
                <td><div>{timeAgo(r.lastCommitTs, snap.now)}</div><div className="sub">{r.author}</div></td><td className="reason">{r.note}</td></tr>
            ))}</tbody>
          </table></div>
        )}
      </Box>

      <Box title={`Stashes (${snap.stashes.length})`} icon={<StackIcon size={16} />}>
        {snap.stashes.length === 0 ? <div className="empty">No stashes.</div> : (
          <div className="tbl-wrap"><table className="tbl"><tbody>{snap.stashes.map((s) => (
            <tr key={s.name}><td className="mono">{s.name}</td><td>{s.message}</td><td className="muted">{timeAgo(s.ts, snap.now)}</td></tr>
          ))}</tbody></table></div>
        )}
      </Box>
    </>
  );
}
