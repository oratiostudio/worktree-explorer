import { verdictLabel } from "../lib/deepScan";
import type { Evidence } from "../lib/types";

/** Why a kept item stays: what blocks removal, then what the default branch already holds of it. */
export function Kept({ kind, name, blocked, evidence }: { kind: "worktree" | "branch"; name: string; blocked: string; evidence?: Evidence }) {
  return (
    <div className="result no">
      <strong>{kind === "branch" ? "Keep branch" : "Keep"}</strong> <span className="mono">{name}</span>: {blocked}
      {evidence && <div className="reason">{verdictLabel(evidence.verdict)}{evidence.reasons.length > 0 && ` (${evidence.reasons.join("; ")})`}</div>}
    </div>
  );
}
