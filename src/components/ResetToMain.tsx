import { useEffect, useState } from "react";
import { Button, Dialog } from "@primer/react";
import { SyncIcon } from "@primer/octicons-react";
import { api, isDesktop } from "../lib/api";
import { agentItems, explainKept } from "../lib/deepScan";
import { size } from "../lib/format";
import { planData } from "../lib/screen";
import { useScreenData } from "../lib/screenContext";
import type { Evidence, ResetPlan, ResetReport, Snapshot } from "../lib/types";
import { useFixWithClaude } from "./FixWithClaude";
import { Kept } from "./Kept";
import { Box } from "./ui";

/**
 * "All work is finished": verify every worktree and branch against the remote, show what would go and what stays, then remove it
 * with one button and fast-forward the default branch. Every check is made again in the backend just before each removal.
 */
export function ResetToMain({ snap, onChanged }: { snap: Snapshot; onChanged: () => void }) {
  const [plan, setPlan] = useState<ResetPlan | null>(null);
  const [report, setReport] = useState<ResetReport | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState<"" | "verify" | "remove">("");
  const [open, setOpen] = useState(false);
  const [dir, setDir] = useState("");
  const [canCheck, setCanCheck] = useState(true);
  const [ack, setAck] = useState(false);
  const [explained, setExplained] = useState<Record<string, Evidence>>({});
  const [verifiedAt, setVerifiedAt] = useState(0);
  const claude = useFixWithClaude(snap.path, snap.name);

  useEffect(() => { setPlan(null); setReport(null); setError(""); }, [snap.path]);
  useEffect(() => { api.processCheckAvailable().then(setCanCheck).catch(() => setCanCheck(false)); }, []);
  useEffect(() => { api.homeDir().then((h) => setDir(`${h}/worktree-explorer-backups`)); }, []);

  useScreenData("verify", plan ? { verifiedTs: verifiedAt, result: planData(plan, explained) }
    : report ? { removalRan: true, done: report.done.length, leftAlone: report.skipped.length }
    : { notVerifiedYet: true, running: busy === "verify", failed: !!error });

  const verify = async () => {
    setBusy("verify"); setError(""); setReport(null); setPlan(null);
    try {
      setVerifiedAt(Math.floor(Date.now() / 1000));
      const next = await api.resetPlan(snap.path, ack);
      setExplained(await explainKept(api, snap.path, next));
      setPlan(next);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy("");
      onChanged(); // verifying fetches, so what the other boxes show may have changed
    }
  };

  const going = plan?.worktrees.filter((w) => w.ok) ?? [];
  const staying = plan?.worktrees.filter((w) => !w.ok) ?? [];
  const goingBranches = plan?.branches.filter((b) => b.ok) ?? [];
  const stayingBranches = plan?.branches.filter((b) => !b.ok) ?? [];
  const kept = going.reduce((n, w) => n + w.keep.length, 0);
  const total = going.reduce((n, w) => n + w.bytes, 0);

  const run = async () => {
    setBusy("remove"); setError("");
    try {
      setReport(await api.resetToMain(
        snap.path,
        going.map((w) => ({ id: w.path, commit: w.head })),
        goingBranches.map((b) => ({ id: b.name, commit: b.tip })),
        dir,
        ack,
      ));
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(""); setOpen(false); setPlan(null);
      onChanged();
    }
  };

  return (
    <>
      <Box title="Verify and reset to main" icon={<SyncIcon size={16} />}
        right={<Button size="small" disabled={!isDesktop || !!busy} onClick={verify}>{busy === "verify" ? "Asking the remote…" : "Verify"}</Button>}>
        <div className="box-body">
          {!plan && !report && !error && (
            <div className="reason">For when your work is finished: checks every worktree and branch against what <code>origin</code> holds right now, then removes the ones that are safe and brings the default branch up to date. Verifying fetches from <code>origin</code> and removes nothing.</div>
          )}
          {!canCheck && (
            <label style={{ display: "flex", gap: 8, marginTop: 8, alignItems: "flex-start" }}>
              <input type="checkbox" checked={ack} onChange={(e) => { setAck(e.target.checked); setPlan(null); }} style={{ marginTop: 4 }} />
              <span>This system cannot check for programs running inside worktrees. I confirm that no editor, terminal or agent is using them.</span>
            </label>
          )}
          {error && <div className="result no"><strong>Stopped:</strong> {error}</div>}
          {plan && (
            <>
              <p style={{ margin: "4px 0 8px" }}>
                <strong>{going.length}</strong> worktree{going.length === 1 ? "" : "s"} ({size(total)}) and <strong>{goingBranches.length}</strong> branch{goingBranches.length === 1 ? "" : "es"} can be removed. {staying.length + stayingBranches.length} stay.
                {plan.stashes > 0 && ` Your ${plan.stashes} stash${plan.stashes === 1 ? "" : "es"} are kept.`}
              </p>
              {going.map((w) => (
                <div key={w.path} className="result ok">
                  <strong>Remove</strong> <span className="mono">{w.name}</span> ({size(w.bytes)}): {w.reasons.join("; ")}
                  {w.rebuildable.length > 0 && <div className="reason">Deleted, a build recreates them: {w.rebuildable.join(", ")}</div>}
                  {w.keep.length > 0 && <div className="reason warn">Copied to the backup folder first: {w.keep.join(", ")}</div>}
                </div>
              ))}
              {goingBranches.map((b) => <div key={b.name} className="result ok"><strong>Delete branch</strong> <span className="mono">{b.name}</span>: {b.reason}</div>)}
              {staying.map((w) => <Kept key={w.path} kind="worktree" name={w.name} blocked={w.reasons.join("; ")} evidence={explained[`wt:${w.path}`]} />)}
              {stayingBranches.map((b) => <Kept key={b.name} kind="branch" name={b.name} blocked={b.reason} evidence={explained[`br:${b.name}`]} />)}
              {claude.panel}
              <div style={{ marginTop: 10 }}>
                <Button variant="danger" size="small" onClick={() => setOpen(true)}>Remove and reset to {plan.defaultBranch}…</Button>{" "}
                <Button size="small" disabled={claude.busy} onClick={() => claude.launch(agentItems(plan, explained), verifiedAt)}>Review with Claude</Button>
              </div>
            </>
          )}
          {report && (
            <>
              {report.done.map((m) => <div key={m} className="result ok"><strong>Done:</strong> {m}</div>)}
              {report.skipped.map((m) => <div key={m} className="result no"><strong>Left alone:</strong> {m}</div>)}
              {report.backup && <div className="reason">Backups are in <code>{report.backup}</code></div>}
              {report.undo.length > 0 && <code style={{ whiteSpace: "pre-wrap" }}>{report.undo.join("\n")}</code>}
            </>
          )}
        </div>
      </Box>
      {open && plan && (
        <Dialog
          title={`Reset ${snap.name} to ${plan.defaultBranch}?`}
          onClose={() => !busy && setOpen(false)}
          width="large"
          footerButtons={[
            { buttonType: "default", content: "Cancel", onClick: () => setOpen(false), disabled: !!busy },
            { buttonType: "danger", content: busy === "remove" ? "Verifying and removing…" : "Remove", onClick: run, disabled: !!busy || !dir.trim() },
          ]}
        >
          <p style={{ marginTop: 0 }}>
            Removes {going.length} worktree{going.length === 1 ? "" : "s"} and {goingBranches.length} branch{goingBranches.length === 1 ? "" : "es"}, then fast-forwards {plan.defaultBranch}. Each is verified against <code>origin</code> again first. <code>--force</code> is not used.
          </p>
          <div className="reason" style={{ marginBottom: 6 }}>Backup folder for ignored files that cannot be rebuilt ({kept} listed), outside the repository</div>
          <div style={{ display: "flex", gap: 8 }}>
            <input className="mono" style={{ flex: 1 }} value={dir} onChange={(e) => setDir(e.target.value)} />
            <Button size="small" onClick={async () => { const f = await api.pickFolder(); if (f) setDir(f); }}>Browse…</Button>
          </div>
        </Dialog>
      )}
    </>
  );
}
