import { useEffect, useState } from "react";
import { Button, Dialog } from "@primer/react";
import { ArchiveIcon } from "@primer/octicons-react";
import { api, isDesktop } from "../lib/api";
import type { ActionResult, Snapshot } from "../lib/types";
import { Box } from "./ui";
import { useScreenData } from "../lib/screenContext";

/**
 * Cleanup for a repository that GitHub reports as archived. An archived repo takes no more pushes, so "push it first" is not
 * possible and local-only commits would be lost for good. Instead every local branch is written to a `git bundle` that is verified
 * before anything is deleted, uncommitted edits are saved as a patch, and only then are worktrees and local branches removed.
 * The GitHub lookup happens only when the button is pressed, and again inside the backend when the cleanup runs.
 */
export function ArchivedCleanup({ snap, onChanged }: { snap: Snapshot; onChanged: () => void }) {
  const [state, setState] = useState<"idle" | "checking" | "archived" | "active" | "error">("idle");
  const [error, setError] = useState("");
  const [open, setOpen] = useState(false);
  const [dir, setDir] = useState("");
  const [ack, setAck] = useState(false);
  const [canCheck, setCanCheck] = useState(true);
  const [ackProc, setAckProc] = useState(false);
  const [ghDefault, setGhDefault] = useState<string | null>(null); // GitHub's default branch: the backend never deletes it, whatever origin/HEAD says
  const [procUnsure, setProcUnsure] = useState(false); // the backend could not be sure no program is running (lsof partial)
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<ActionResult | null>(null);

  useEffect(() => { setState("idle"); setResult(null); setProcUnsure(false); setGhDefault(null); }, [snap.path]);
  useEffect(() => { api.processCheckAvailable().then(setCanCheck).catch(() => setCanCheck(false)); }, []);
  useEffect(() => { api.homeDir().then((h) => setDir(`${h}/worktree-explorer-backups`)); }, []);

  const branches = snap.branches.filter((b) => !b.isDefault && !b.isCurrent && b.name !== ghDefault);
  // the backend leaves a worktree alone when it has either default branch checked out
  const protectedBranches = new Set([ghDefault, ...snap.branches.filter((b) => b.isDefault).map((b) => b.name)]);
  const worktrees = snap.worktrees.filter((w) => !w.isMain && !(w.branch && protectedBranches.has(w.branch)));
  const localOnly = branches.filter((b) => b.aheadMain > 0 && (!b.upstream || b.upstreamGone)).length;
  const dirty = worktrees.filter((w) => w.status === "NEEDS COMMIT").length;

  useScreenData("archived", { githubCheck: state, cleanupRan: result ? result.ok : null });

  const check = async () => {
    setState("checking"); setError(""); setResult(null);
    try {
      const info = await api.checkArchived(snap.path);
      setGhDefault(info.defaultBranch);
      setState(info.archived ? "archived" : "active");
    } catch (e) {
      setError(String(e)); setState("error");
    }
  };
  const close = () => { if (!busy) { setOpen(false); setAck(false); setAckProc(false); } };
  const run = async () => {
    setBusy(true);
    try {
      const r = await api.archivedCleanup(snap.path, dir, ack, ackProc);
      if (!r.ok && r.message.includes("cannot check whether programs")) setProcUnsure(true);
      setResult(r);
    } catch (e) {
      setResult({ ok: false, message: String(e), undo: null });
    } finally {
      setBusy(false); setOpen(false); setAck(false); setAckProc(false);
      onChanged();
    }
  };
  const pick = async () => { const f = await api.pickFolder(); if (f) setDir(f); };

  return (
    <>
      <Box title="Archived repository" icon={<ArchiveIcon size={16} />}
        right={<Button size="small" disabled={!isDesktop || state === "checking"} onClick={check}>{state === "checking" ? "Asking GitHub…" : "Check if archived"}</Button>}>
        <div className="box-body">
          {state === "idle" && <div className="reason">An archived repository takes no more pushes. Check with GitHub (through <code>gh</code>) to unlock a backup-then-clean-up for everything that is only on this machine. Nothing is sent until you press the button.</div>}
          {state === "active" && <div className="reason">GitHub does not report this repository as archived, so the normal cleanup above applies.</div>}
          {state === "error" && <div className="result no"><strong>Could not check:</strong> {error}</div>}
          {state === "archived" && (
            <>
              <div className="flash warn" style={{ marginTop: 0 }}>This repository is <strong>archived on GitHub</strong>, so it is read-only there. Local-only commits can never be pushed.</div>
              <p style={{ margin: "8px 0" }}>
                {branches.length} local branch{branches.length === 1 ? "" : "es"} ({localOnly} with commits that exist nowhere else) and {worktrees.length} worktree{worktrees.length === 1 ? "" : "s"}
                {dirty > 0 ? ` (${dirty} with uncommitted changes)` : ""} would be backed up, then removed.
              </p>
              <Button variant="danger" size="small" disabled={!isDesktop || (branches.length === 0 && worktrees.length === 0)} onClick={() => { setResult(null); setOpen(true); }}>Back up and clean up…</Button>
            </>
          )}
          {result && (
            <div className={`result ${result.ok ? "ok" : "no"}`} style={{ marginTop: 8 }}>
              <strong>{result.ok ? "Done" : result.undo ? "Partly done" : "Refused"}:</strong> {result.message}
              {result.undo && <code>restore: {result.undo}</code>}
            </div>
          )}
        </div>
      </Box>
      {open && (
        <Dialog
          title={`Back up and clean up ${snap.name}?`}
          onClose={close}
          width="large"
          footerButtons={[
            { buttonType: "default", content: "Cancel", onClick: close, disabled: busy },
            { buttonType: "danger", content: busy ? "Backing up…" : "Back up and delete", onClick: run, disabled: busy || !ack || !dir.trim() || ((!canCheck || procUnsure) && worktrees.length > 0 && !ackProc) },
          ]}
        >
          <ol style={{ paddingLeft: 18, margin: "0 0 12px" }}>
            <li>GitHub is asked again, and the cleanup stops unless the repository is archived.</li>
            <li>All local branches are written to one <code>git bundle</code> file, which is verified and compared tip by tip.</li>
            <li>Uncommitted edits in each worktree are saved as a <code>.patch</code> file.</li>
            <li>Only then are worktrees removed and local branches deleted. The default branch, the main checkout&apos;s branch, remote branches and stashes are kept.</li>
          </ol>
          <div className="reason" style={{ marginBottom: 6 }}>Backup folder (outside the repository)</div>
          <div style={{ display: "flex", gap: 8, marginBottom: 12 }}>
            <input className="mono" style={{ flex: 1 }} value={dir} onChange={(e) => setDir(e.target.value)} />
            <Button size="small" onClick={pick}>Browse…</Button>
          </div>
          <div className="reason" style={{ marginBottom: 12 }}>
            Refused outright, with nothing changed, if a worktree is locked, has a program running in it, has merge conflicts, or has untracked or ignored files (a bundle cannot hold those). The one exception is regenerable build output such as <code>node_modules</code> or <code>target</code>, which is deleted with the worktree.
          </div>
          <div className="flash warn" style={{ marginBottom: 12 }}>
            This is the one action that removes worktrees with <code>--force</code>. Its safety checks run just before each step but cannot be atomic, so do not use the repository from anywhere else while it runs. The verified backup is what you fall back on. See "Known limitations" in SECURITY.md.
          </div>
          <label style={{ display: "flex", gap: 8, alignItems: "flex-start" }}>
            <input type="checkbox" checked={ack} onChange={(e) => setAck(e.target.checked)} style={{ marginTop: 4 }} />
            <span>The repository is archived and I have what I need from it. I understand restoring means fetching from the backup.</span>
          </label>
          {(!canCheck || procUnsure) && worktrees.length > 0 && (
            <label style={{ display: "flex", gap: 8, marginTop: 10, alignItems: "flex-start" }}>
              <input type="checkbox" checked={ackProc} onChange={(e) => setAckProc(e.target.checked)} style={{ marginTop: 4 }} />
              <span>{canCheck ? "The check for programs running inside worktrees could not be completed." : "This system cannot check for programs running inside worktrees."} I confirm that no editor, terminal or agent is using them.</span>
            </label>
          )}
        </Dialog>
      )}
    </>
  );
}
