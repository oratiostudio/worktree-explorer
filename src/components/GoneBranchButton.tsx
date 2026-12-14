import { useState } from "react";
import { Button, Dialog } from "@primer/react";
import { api, isDesktop } from "../lib/api";
import type { ActionResult, Branch, Snapshot } from "../lib/types";

/**
 * "Clean up locally" for a branch whose upstream was deleted on the remote. Such a branch is not provably
 * merged (a squash merge looks the same as abandoned work), so it needs a warning and a tick before it can go.
 * The backend re-checks that the branch is still the one shown, and returns a command that recreates it.
 */
export function GoneBranchButton({ snap, branch, onChanged }: { snap: Snapshot; branch: Branch; onChanged: () => void }) {
  const [open, setOpen] = useState(false);
  const [ack, setAck] = useState(false);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<ActionResult | null>(null);

  if (!branch.upstreamGone || branch.action !== "Review" || branch.isDefault || branch.isCurrent || branch.worktree) return null;

  const close = () => { if (!busy) { setOpen(false); setAck(false); } };
  const run = async () => {
    setBusy(true);
    try {
      setResult(await api.deleteGoneBranch(snap.path, branch.name, ack));
    } catch (e) {
      setResult({ ok: false, message: String(e), undo: null });
    } finally {
      setBusy(false); setOpen(false); setAck(false);
      onChanged();
    }
  };

  return (
    <>
      <Button size="small" variant="danger" disabled={!isDesktop} onClick={() => { setResult(null); setOpen(true); }}>Clean up locally…</Button>
      {result && (
        <div className={`result ${result.ok ? "ok" : "no"}`} style={{ marginTop: 6 }}>
          <strong>{result.ok ? "Done" : "Refused"}:</strong> {result.message}
          {result.undo && <code>undo: {result.undo}</code>}
        </div>
      )}
      {open && (
        <Dialog
          title={`Delete local branch ${branch.name}?`}
          onClose={close}
          width="large"
          footerButtons={[
            { buttonType: "default", content: "Cancel", onClick: close, disabled: busy },
            { buttonType: "danger", content: busy ? "Deleting…" : "Delete locally", onClick: run, disabled: busy || !ack },
          ]}
        >
          <div className="flash warn" style={{ marginTop: 0 }}>
            The remote copy of this branch was deleted. If its pull request was squash-merged, your work is safe in <strong>{snap.base}</strong>. If it was
            closed without merging, or the branch was deleted by mistake, the commits below may exist <strong>only on this machine</strong>, and deleting the
            branch stops them being reachable.
          </div>
          <ul style={{ paddingLeft: 18, margin: "12px 0" }}>
            <li><strong>{branch.aheadMain}</strong> commit{branch.aheadMain === 1 ? "" : "s"} not in {snap.base}</li>
            <li>Last commit: <span className="mono">{branch.subject || "(no subject)"}</span> by {branch.author || "unknown"}</li>
            <li>Tip: <span className="mono">{branch.sha}</span> (this is how to get it back)</li>
          </ul>
          <p className="reason" style={{ marginTop: 0 }}>Check the pull request on the remote before you continue. A restore command is shown afterwards, and git's reflog keeps the commits for a while.</p>
          <label style={{ display: "flex", gap: 8, alignItems: "flex-start" }}>
            <input type="checkbox" checked={ack} onChange={(e) => setAck(e.target.checked)} style={{ marginTop: 4 }} />
            <span>I checked that this work was merged, or I do not need these commits.</span>
          </label>
        </Dialog>
      )}
    </>
  );
}
