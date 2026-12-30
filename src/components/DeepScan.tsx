import { useEffect, useState } from "react";
import { Button } from "@primer/react";
import { HubotIcon, SearchIcon } from "@primer/octicons-react";
import { api, isDesktop } from "../lib/api";
import { agentItems, scanRepo, type ScanResult } from "../lib/deepScan";
import { size, timeAgo } from "../lib/format";
import type { RepoRef } from "../lib/types";
import { useFixWithClaude } from "./FixWithClaude";
import { Kept } from "./Kept";
import { Box } from "./ui";

/** State lives above the overview, so the results survive opening a repository and coming back. */
export function useDeepScan() {
  const [results, setResults] = useState<ScanResult[]>([]);
  const [progress, setProgress] = useState<string | null>(null);
  const run = async (repos: RepoRef[], ack: boolean) => {
    setResults([]);
    // one at a time: each repository is fetched, and GitHub is asked about its branches
    for (const [i, repo] of repos.entries()) {
      setProgress(`${repo.name} (${i + 1} of ${repos.length})`);
      const r = await scanRepo(api, repo, ack);
      setResults((all) => [...all, r]);
    }
    setProgress(null);
  };
  return { results, progress, run };
}

function RepoResult({ r, onOpen }: { r: ScanResult; onOpen: (path: string) => void }) {
  const claude = useFixWithClaude(r.repo.path, r.repo.name);
  const plan = r.plan;
  const going = plan?.worktrees.filter((w) => w.ok) ?? [];
  const goingBranches = plan?.branches.filter((b) => b.ok) ?? [];
  return (
    <div className="box-body">
      <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
        <strong>{r.repo.name}</strong>
        {plan && <span className="muted">{going.length} worktree{going.length === 1 ? "" : "s"} ({size(going.reduce((n, w) => n + w.bytes, 0))}) and {goingBranches.length} branch{goingBranches.length === 1 ? "" : "es"} can go</span>}
        <span className="muted">scanned {timeAgo(r.at)}</span>
        <span style={{ flex: 1 }} />
        <Button size="small" onClick={() => onOpen(r.repo.path)}>Open</Button>
        {plan && <Button size="small" leadingVisual={HubotIcon} onClick={() => claude.launch(agentItems(plan, r.explained), r.at)} disabled={claude.busy}>Review with Claude</Button>}
        {plan && claude.helpButton}
      </div>
      {claude.panel}
      {r.error && <div className="result no">Could not verify: {r.error}</div>}
      {going.map((w) => <div key={w.path} className="result ok"><strong>Can go</strong> <span className="mono">{w.name}</span>: {w.reasons.join("; ")}</div>)}
      {goingBranches.map((b) => <div key={b.name} className="result ok"><strong>Branch can go</strong> <span className="mono">{b.name}</span>: {b.reason}</div>)}
      {plan?.worktrees.filter((w) => !w.ok).map((w) => <Kept key={w.path} kind="worktree" name={w.name} blocked={w.reasons.join("; ")} evidence={r.explained[`wt:${w.path}`]} />)}
      {plan?.branches.filter((b) => !b.ok).map((b) => <Kept key={b.name} kind="branch" name={b.name} blocked={b.reason} evidence={r.explained[`br:${b.name}`]} />)}
    </div>
  );
}

export function DeepScan({ scan, repos, onOpen }: { scan: ReturnType<typeof useDeepScan>; repos: RepoRef[]; onOpen: (path: string) => void }) {
  const [canCheck, setCanCheck] = useState(true);
  const [ack, setAck] = useState(false);
  useEffect(() => { api.processCheckAvailable().then(setCanCheck).catch(() => setCanCheck(false)); }, []);
  return (
    <Box title="Deep scan" icon={<SearchIcon size={16} />}
      right={<Button size="small" disabled={!isDesktop || !!scan.progress || repos.length === 0} onClick={() => scan.run(repos, !canCheck && ack)}>{scan.progress ? `Verifying ${scan.progress}…` : "Scan all repositories"}</Button>}>
      {scan.results.length === 0 && !scan.progress && (
        <div className="box-body reason">Checks every worktree and branch in every repository against its remote and shows what can go and why the rest stays. It fetches, and removes nothing.</div>
      )}
      {!canCheck && (
        <label className="box-body" style={{ display: "flex", gap: 8 }}>
          <input type="checkbox" checked={ack} onChange={(e) => setAck(e.target.checked)} />
          <span>This system cannot check for programs running inside worktrees. I confirm that no editor, terminal or agent is using them.</span>
        </label>
      )}
      {scan.results.map((r) => <RepoResult key={r.repo.path} r={r} onOpen={onOpen} />)}
    </Box>
  );
}
