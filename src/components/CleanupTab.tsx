import { useEffect, useMemo, useState } from "react";
import { Button, Dialog } from "@primer/react";
import { CheckIcon, CopyIcon, FileDirectoryIcon, TrashIcon } from "@primer/octicons-react";
import { api, isDesktop } from "../lib/api";
import type { ActionResult, Proc, Snapshot } from "../lib/types";
import { useScreenData } from "../lib/screenContext";
import { ArchivedCleanup } from "./ArchivedCleanup";
import { GoneBranchButton } from "./GoneBranchButton";
import { ResetToMain } from "./ResetToMain";
import { Box, LiveBadge, StatusLabel, wtVariant, groupProcs } from "./ui";

const q = (s: string) => `'${s.replace(/'/g, `'\\''`)}'`;

interface Item { key: string; kind: "worktree" | "branch"; name: string; target: string; proof: string[]; blocked: string | null; flag?: "-d" | "-D" }
interface Outcome { item: Item; result: ActionResult }

export function CleanupTab({ snap, activity, onChanged }: { snap: Snapshot; activity: Record<string, Proc[]>; onChanged: () => void }) {
  const [copied, setCopied] = useState(false);
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [confirming, setConfirming] = useState(false);
  const [running, setRunning] = useState(false);
  const [outcomes, setOutcomes] = useState<Outcome[] | null>(null);
  // Without `lsof` (e.g. Windows) the app cannot see programs running inside a worktree.
  const [canCheck, setCanCheck] = useState(true);
  const [ack, setAck] = useState(false);
  useEffect(() => { api.processCheckAvailable().then(setCanCheck).catch(() => setCanCheck(false)); }, []);

  const needsAttention = snap.worktrees.filter((w) => ["NEEDS COMMIT", "NEEDS PUSH", "CONFLICTED", "NEEDS MERGE"].includes(w.status));
  const review = snap.branches.filter((b) => b.action === "Review" || b.action === "Archive");
  const remoteMerged = snap.remoteBranches.filter((r) => r.merged);

  const items: Item[] = useMemo(() => {
    const out: Item[] = [];
    for (const w of snap.worktrees) {
      if (w.isMain) continue;
      const gone = w.missing || w.prunable !== null;
      const safe = gone || w.status === "ABANDONED" || (w.status === "SAFE" && w.uniqueVsDefault === 0);
      if (!safe) continue;
      const live = activity[w.path];
      out.push({
        key: `wt:${w.path}`, kind: "worktree", name: w.name, target: w.path,
        proof: gone ? ["directory no longer exists — only git's bookkeeping is removed"] : w.reasons,
        blocked: w.locked ? `locked (${w.locked})`
          : w.ignoredFiles.length ? `contains ignored files git would delete (${w.ignoredFiles.join(", ")}) — copy or remove them yourself first`
          : live?.length ? `in use by ${groupProcs(live).map((g) => g.label).join(", ")}` : null,
      });
    }
    for (const b of snap.branches) {
      if (b.action === "Delete" && b.deletable) out.push({ key: `br:${b.name}`, kind: "branch", name: b.name, target: b.name, proof: b.proof, blocked: null, flag: b.merged ? "-d" : "-D" });
    }
    return out;
  }, [snap, activity]);

  const selectable = items.filter((i) => !i.blocked);
  const chosen = items.filter((i) => picked.has(i.key) && !i.blocked);
  const toggle = (k: string) => setPicked((s) => { const n = new Set(s); n.has(k) ? n.delete(k) : n.add(k); return n; });

  const script = useMemo(() => {
    const L = [`# Equivalent commands for ${snap.name} (the app runs these itself, with safety re-checks)`, `cd ${q(snap.path)}`];
    items.filter((i) => i.kind === "worktree").forEach((i) => L.push(`git worktree remove ${q(i.target)}`));
    if (snap.worktrees.some((w) => w.missing || w.prunable)) L.push("git worktree prune");
    items.filter((i) => i.kind === "branch").forEach((i) => L.push(`git branch ${i.flag ?? "-d"} -- ${q(i.target)}${i.flag === "-D" ? "   # every commit is already in the default branch (patch-equivalent)" : ""}`));
    remoteMerged.forEach((r) => L.push(`# git push origin --delete ${q(r.name)}   # remote deletes are never done by the app`));
    return L.join("\n");
  }, [snap, items, remoteMerged]);

  useScreenData("cleanup", {
    safeToRemove: items.map((i) => {
      const w = i.kind === "worktree" ? snap.worktrees.find((x) => x.path === i.target) : undefined;
      return {
        name: i.name, kind: i.kind, selected: picked.has(i.key), blocked: !!i.blocked,
        blockedBy: w && i.blocked ? (w.locked ? "locked" : w.ignoredFiles.length ? "ignored-files" : "program-running") : null,
      };
    }),
    mustBeProtectedFirst: needsAttention.map((w) => w.name),
    needsDecision: review.map((b) => b.name),
    lastRun: outcomes?.map((o) => ({ name: o.item.name, kind: o.item.kind, done: o.result.ok })) ?? null,
  });

  const copy = async () => { await navigator.clipboard.writeText(script); setCopied(true); setTimeout(() => setCopied(false), 1800); };

  const run = async () => {
    setRunning(true);
    const done: Outcome[] = [];
    try {
      // worktrees first, so a branch that was checked out there is free to evaluate afterwards
      for (const item of [...chosen.filter((i) => i.kind === "worktree"), ...chosen.filter((i) => i.kind === "branch")]) {
        let result: ActionResult;
        try {
          result = item.kind === "worktree" ? await api.removeWorktree(snap.path, item.target, ack) : await api.deleteBranch(snap.path, item.target);
        } catch (e) {
          result = { ok: false, message: String(e), undo: null };
        }
        // the backend could not run its process check for this worktree even though lsof exists: offer the acknowledgement as when it is missing
        if (item.kind === "worktree" && !result.ok && result.message.includes("cannot check whether programs")) setCanCheck(false);
        done.push({ item, result });
      }
    } finally {
      setOutcomes(done); setPicked(new Set()); setConfirming(false); setRunning(false); setAck(false);
      onChanged();
    }
  };

  return (
    <>
      <div className="flash info">
        Nothing changes until you select items and confirm. Every action is re-verified against the live repo at the moment it runs, never uses <code>--force</code> (the exceptions are a branch whose remote was deleted, which you must confirm with a warning, and the archived-repository backup below, which saves your work first), and refuses anything with uncommitted work, unpushed commits, or a running process inside.
        {!isDesktop && " (Actions are disabled in the browser preview — use the desktop app.)"}
      </div>

      <ResetToMain snap={snap} onChanged={onChanged} />

      {outcomes && (
        <Box title="Last run" right={<Button size="small" onClick={() => setOutcomes(null)}>Dismiss</Button>}>
          <div className="box-body">
            {outcomes.map((o) => (
              <div key={o.item.key} className={`result ${o.result.ok ? "ok" : "no"}`}>
                <strong>{o.result.ok ? "Done" : "Refused"}:</strong> {o.item.kind} <span className="mono">{o.item.name}</span> — {o.result.message}
                {o.result.undo && <code>undo: {o.result.undo}</code>}
              </div>
            ))}
          </div>
        </Box>
      )}

      <Box title={`Must be protected first (${needsAttention.length})`} icon={<FileDirectoryIcon size={16} />}>
        {needsAttention.length === 0 ? <div className="empty">No worktree has unprotected work.</div> : (
          <div className="tbl-wrap"><table className="tbl"><tbody>{needsAttention.map((w) => (
            <tr key={w.path}><td className="cell-name">{w.name}</td><td><StatusLabel text={w.status} variant={wtVariant[w.status]} /></td>
              <td className="reason warn">{w.reasons.join("; ")}</td><td><LiveBadge procs={activity[w.path]} /></td><td className="mono muted">{w.branch ?? "detached"}</td></tr>
          ))}</tbody></table></div>
        )}
      </Box>

      <Box title={`Safe to remove (${items.length})`} icon={<TrashIcon size={16} />}
        right={<>
          <Button size="small" onClick={() => setPicked(new Set(picked.size === selectable.length ? [] : selectable.map((i) => i.key)))} disabled={selectable.length === 0}>
            {picked.size === selectable.length && selectable.length > 0 ? "Clear" : "Select all"}
          </Button>
          <Button size="small" variant="danger" leadingVisual={TrashIcon} disabled={!isDesktop || chosen.length === 0} onClick={() => setConfirming(true)}>
            Remove selected ({chosen.length})
          </Button>
        </>}>
        {items.length === 0 ? <div className="empty">Nothing to clean — this repo is tidy.</div> : items.map((i) => (
          <label key={i.key} className="check-row" style={{ opacity: i.blocked ? 0.6 : 1 }}>
            <input type="checkbox" checked={picked.has(i.key)} disabled={!!i.blocked} onChange={() => toggle(i.key)} />
            <div className="grow">
              <div><strong className={i.kind === "branch" ? "mono" : ""}>{i.name}</strong> <span className="muted">· {i.kind}</span></div>
              <div className="reason">{i.proof.join("; ")}</div>
              {i.blocked && <div className="reason warn">Blocked: {i.blocked}</div>}
            </div>
          </label>
        ))}
      </Box>

      <Box title={`Needs a human decision (${review.length})`}>
        {review.length === 0 ? <div className="empty">None.</div> : (
          <div className="tbl-wrap"><table className="tbl"><tbody>{review.map((b) => (
            <tr key={b.name}><td className="mono cell-name">{b.name}</td><td>{b.action}</td><td className="reason">{b.rationale}</td><td><GoneBranchButton snap={snap} branch={b} onChanged={onChanged} /></td></tr>
          ))}</tbody></table></div>
        )}
      </Box>

      <ArchivedCleanup snap={snap} onChanged={onChanged} />

      <Box title="Equivalent shell commands" right={<Button size="small" leadingVisual={copied ? CheckIcon : CopyIcon} onClick={copy}>{copied ? "Copied" : "Copy"}</Button>}>
        <pre className="cmds">{script}</pre>
      </Box>

      {confirming && (
        <Dialog
          title={`Remove ${chosen.length} item${chosen.length === 1 ? "" : "s"}?`}
          onClose={() => !running && setConfirming(false)}
          width="large"
          footerButtons={[
            { buttonType: "default", content: "Cancel", onClick: () => setConfirming(false), disabled: running },
            { buttonType: "danger", content: running ? "Removing…" : "Remove", onClick: run, disabled: running || (!canCheck && !ack && chosen.some((i) => i.kind === "worktree")) },
          ]}
        >
          <p style={{ marginTop: 0 }}>Each item is re-checked just before it runs. Anything that is no longer provably safe is skipped, and restore commands are shown for what is removed.</p>
          <ul style={{ paddingLeft: 18, margin: 0 }}>
            {chosen.map((i) => (
              <li key={i.key} style={{ marginBottom: 6 }}>
                <strong className={i.kind === "branch" ? "mono" : ""}>{i.name}</strong> <span className="muted">({i.kind}{i.kind === "worktree" ? ": git worktree remove" : `: git branch ${i.flag ?? "-d"}`})</span>
                <div className="reason">{i.proof.join("; ")}</div>
              </li>
            ))}
          </ul>
          {!canCheck && chosen.some((i) => i.kind === "worktree") && (
            <label style={{ display: "flex", gap: 8, marginTop: 16, alignItems: "flex-start" }}>
              <input type="checkbox" checked={ack} onChange={(e) => setAck(e.target.checked)} style={{ marginTop: 4 }} />
              <span>This system cannot check for programs running inside worktrees. I confirm that no editor, terminal or agent is using the worktrees listed above.</span>
            </label>
          )}
        </Dialog>
      )}
    </>
  );
}
