import { Label } from "@primer/react";
import { GitBranchIcon, HubotIcon, PersonIcon, SparkleFillIcon, QuestionIcon } from "@primer/octicons-react";
import type { Owner, Proc } from "../lib/types";

type Variant = "default" | "primary" | "secondary" | "accent" | "success" | "attention" | "severe" | "danger" | "done" | "sponsors";

export const wtVariant: Record<string, Variant> = {
  SAFE: "success", "NEEDS COMMIT": "attention", "NEEDS PUSH": "attention",
  "NEEDS MERGE": "done", ABANDONED: "secondary", CONFLICTED: "danger",
};
export const branchVariant: Record<string, Variant> = {
  default: "accent", merged: "success", ahead: "accent", diverged: "severe", gone: "attention", abandoned: "secondary",
};
export const actionVariant: Record<string, Variant> = {
  Keep: "secondary", Delete: "danger", Push: "attention", "Open PR": "done", Rebase: "severe", Review: "attention", Archive: "secondary",
};

export const StatusLabel = ({ text, variant }: { text: string; variant: Variant }) => <Label variant={variant}>{text}</Label>;

export function OwnerBadge({ owner }: { owner: Owner }) {
  const map = {
    agent: { v: "done" as Variant, icon: <HubotIcon size={12} />, t: "Agent" },
    assisted: { v: "accent" as Variant, icon: <SparkleFillIcon size={12} />, t: "Agent-assisted" },
    human: { v: "secondary" as Variant, icon: <PersonIcon size={12} />, t: "Human" },
    unknown: { v: "secondary" as Variant, icon: <QuestionIcon size={12} />, t: "Unknown" },
  }[owner.kind];
  return (
    <span title={owner.hint}>
      <Label variant={map.v}>
        <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>{map.icon}{map.t}</span>
      </Label>
    </span>
  );
}

export const BranchChip = ({ name }: { name: string }) => (
  <span className="branch-chip" title={name}><GitBranchIcon size={12} />{name}</span>
);

export function Score({ value }: { value: number | null }) {
  if (value === null) return <span className="score none">–</span>;
  const c = value >= 90 ? "good" : value >= 70 ? "warn" : "bad";
  return <span className={`score ${c}`} title="Repository health score">{value}</span>;
}

export const AheadBehind = ({ ahead, behind }: { ahead: number; behind: number }) =>
  ahead || behind ? (
    <span className="mono">
      {ahead > 0 && <span className="num-up">↑{ahead}</span>} {behind > 0 && <span className="num-down">↓{behind}</span>}
    </span>
  ) : <span className="muted">—</span>;

export const Box = ({ title, icon, right, children }: { title: React.ReactNode; icon?: React.ReactNode; right?: React.ReactNode; children: React.ReactNode }) => (
  <section className="box">
    <div className="box-header">{icon}{title}<span className="spacer" />{right}</div>
    {children}
  </section>
);

/** Group processes by program so five `claude` helpers read as one badge. */
export function groupProcs(procs: Proc[]): { label: string; kind: Proc["kind"]; pids: number[] }[] {
  const m = new Map<string, { label: string; kind: Proc["kind"]; pids: number[] }>();
  for (const p of procs) {
    const k = `${p.kind}:${p.label}`;
    const g = m.get(k) ?? { label: p.label, kind: p.kind, pids: [] };
    g.pids.push(p.pid);
    m.set(k, g);
  }
  const rank = { agent: 0, editor: 1, shell: 2, other: 3 } as const;
  return [...m.values()].sort((a, b) => rank[a.kind] - rank[b.kind]);
}

export function LiveBadge({ procs }: { procs: Proc[] | undefined }) {
  if (!procs || procs.length === 0) return <span className="muted">idle</span>;
  return (
    <div className="chips">
      {groupProcs(procs).map((g) => (
        <span key={g.label + g.kind} title={`pid ${g.pids.join(", ")}`}>
          <Label variant={g.kind === "agent" ? "done" : g.kind === "editor" ? "accent" : "secondary"}>
            <span style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
              <span className="live-dot" />{g.label}{g.kind === "shell" ? " (terminal)" : g.kind === "editor" ? " (editor)" : ""}
            </span>
          </Label>
        </span>
      ))}
    </div>
  );
}

export const hasAgent = (procs?: Proc[]) => !!procs?.some((p) => p.kind === "agent");
