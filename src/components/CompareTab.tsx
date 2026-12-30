import { useEffect, useMemo, useState } from "react";
import { Button } from "@primer/react";
import { DiffIcon } from "@primer/octicons-react";
import type { Blocked, CompareSource, Comparison, Diff, EditorStatus, FileState, FileVersion, Similar, Snapshot } from "../lib/types";
import { shortPath } from "../lib/format";
import { api } from "../lib/api";
import { useScreenData } from "../lib/screenContext";
import { Box, BranchChip, StatusLabel } from "./ui";

const stateVariant = { subject: "accent", identical: "success", differs: "attention", missing: "secondary", unreadable: "danger" } as const;
const stateText: Record<FileState, string> = { subject: "compared against", identical: "identical", differs: "differs", missing: "missing", unreadable: "unreadable" };
const blockedText: Record<Blocked, string> = {
  binary: "binary file: content is not shown",
  tooLarge: "over the 512 KiB preview limit: content is not shown",
  budget: "this comparison's size budget is used up: content is not shown",
  ignored: "git-ignored file: content is not shown",
};

const DEFAULT_OPEN = "code {path}";
const DEFAULT_DIFF = "code --diff {a} {b}";
const stored = (k: string) => { try { return localStorage.getItem(k) ?? ""; } catch { return ""; } };

function size(n: number | null): string {
  if (n === null) return "";
  return n < 1024 ? `${n} B` : n < 1048576 ? `${(n / 1024).toFixed(1)} KiB` : `${(n / 1048576).toFixed(1)} MiB`;
}

function DiffView({ diff }: { diff: Diff }) {
  const cls = (l: string) => (l.startsWith("@@") ? "hunk" : l.startsWith("+++") || l.startsWith("---") ? "meta" : l[0] === "+" ? "add" : l[0] === "-" ? "del" : "");
  const lines = diff.text.split("\n");
  if (lines[lines.length - 1] === "") lines.pop();
  return <pre className="cmp-diff">{lines.map((l, i) => <div key={i} className={cls(l)}>{l || " "}</div>)}</pre>;
}

/** Read-only: compares the same relative path across the repo's worktrees. Nothing here writes. */
export function CompareTab({ snap, home }: { snap: Snapshot; home: string }) {
  const main = snap.worktrees.find((w) => w.isMain) ?? snap.worktrees[0];
  const [subject, setSubject] = useState(main?.path ?? "");
  const [source, setSource] = useState<CompareSource>("workingTree");
  const [query, setQuery] = useState("");
  const [files, setFiles] = useState<{ list: string[]; truncated: boolean }>({ list: [], truncated: false });
  const [path, setPath] = useState<string | null>(null);
  const [cmp, setCmp] = useState<Comparison | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [pick, setPick] = useState<string | null>(null);
  const [ignoreWs, setIgnoreWs] = useState(false);
  const [diff, setDiff] = useState<Diff | null>(null);
  const [openTpl, setOpenTpl] = useState(() => stored("wte.editorOpen"));
  const [diffTpl, setDiffTpl] = useState(() => stored("wte.editorDiff"));
  const [editor, setEditor] = useState<EditorStatus>({ open: false, diff: false });
  const [note, setNote] = useState<string | null>(null);
  // Suggestions are opt-in per worktree and are never shown as a state. `adhoc` is a one-off pair the user chose.
  const [similar, setSimilar] = useState<Record<string, Similar | "loading">>({});
  const [adhoc, setAdhoc] = useState<{ title: string; subject: FileVersion; other: FileVersion } | null>(null);

  const saveTpl = (key: string, set: (v: string) => void) => (v: string) => { set(v); try { localStorage.setItem(key, v); } catch { /* private mode */ } };
  useEffect(() => {
    let live = true;
    const t = setTimeout(() => {
      api.editorStatus(openTpl.trim() || null, diffTpl.trim() || null).then((s) => { if (live) setEditor(s); }).catch(() => { if (live) setEditor({ open: false, diff: false }); });
    }, 250);
    return () => { live = false; clearTimeout(t); };
  }, [openTpl, diffTpl]);

  const act = (p: Promise<void>, done: string) => { setNote(null); p.then(() => setNote(done)).catch((e) => setError(String(e?.message ?? e))); };
  const copy = (text: string) => { navigator.clipboard?.writeText(text).then(() => setNote("Path copied."), () => setError("Could not copy to the clipboard.")); };

  // A repo switch or refresh can remove the chosen worktree.
  useEffect(() => {
    if (!snap.worktrees.some((w) => w.path === subject)) { setSubject(main?.path ?? ""); setPath(null); setCmp(null); }
  }, [snap, subject, main]);

  useEffect(() => {
    if (!subject) return;
    let live = true;
    const t = setTimeout(() => {
      api.compareListFiles(snap.path, subject, source, query)
        .then((r) => { if (live) { setFiles({ list: r.files, truncated: r.truncated }); setError(null); } })
        .catch((e) => { if (live) { setFiles({ list: [], truncated: false }); setError(String(e?.message ?? e)); } });
    }, 200);
    return () => { live = false; clearTimeout(t); };
  }, [snap.path, subject, source, query]);

  useEffect(() => {
    setCmp(null); setPick(null); setDiff(null); setSimilar({}); setAdhoc(null);
    if (!path || !subject) return;
    let live = true;
    api.compareFiles(snap.path, subject, path, source)
      .then((r) => { if (live) { setCmp(r); setError(null); setPick(r.versions.find((v) => v.state === "differs")?.worktree ?? null); } })
      .catch((e) => { if (live) setError(String(e?.message ?? e)); });
    return () => { live = false; };
  }, [snap, subject, path, source]);

  const findSimilar = (worktree: string) => {
    if (!cmp) return;
    setSimilar((m) => ({ ...m, [worktree]: "loading" }));
    api.compareSimilar(snap.path, subject, cmp.path, worktree, source)
      .then((r) => setSimilar((m) => ({ ...m, [worktree]: r })))
      .catch((e) => { setSimilar((m) => { const n = { ...m }; delete n[worktree]; return n; }); setError(String(e?.message ?? e)); });
  };
  const openCandidate = (worktree: string, candidate: string) => {
    if (!cmp) return;
    api.comparePair(snap.path, subject, cmp.path, worktree, candidate, source)
      .then((r) => { setError(null); setPick(null); setAdhoc({ title: `${cmp.path} ↔ ${candidate}`, subject: r.versions[0], other: r.versions[1] }); })
      .catch((e) => setError(String(e?.message ?? e)));
  };

  const subjectV = adhoc ? adhoc.subject : cmp?.versions[0];
  const other: FileVersion | undefined = adhoc ? adhoc.other : cmp?.versions.find((v) => v.worktree === pick);

  useEffect(() => {
    setDiff(null);
    if (!subjectV || !other || subjectV.text === null || other.text === null) return;
    let live = true;
    api.compareDiff(subjectV.text, other.text, `${subjectV.name} (compared against)`, other.name, ignoreWs)
      .then((d) => { if (live) setDiff(d); })
      .catch((e) => { if (live) setError(String(e?.message ?? e)); });
    return () => { live = false; };
  }, [subjectV, other, ignoreWs]);

  useScreenData("compare", {
    comparedAgainst: snap.worktrees.find((w) => w.path === subject)?.name ?? null, source, file: path,
    versions: cmp?.versions.map((v) => ({ worktree: v.name, state: v.state, tracking: v.tracking, bytes: v.size, contentHidden: v.blocked })) ?? null,
    changedLines: diff?.changedLines ?? null, failed: !!error,
  });

  // Committed content has no file on disk to open; only working-tree files that exist can be opened.
  const onDisk = (v: FileVersion) => source === "workingTree" && (v.state === "subject" || v.state === "identical" || v.state === "differs");
  const branchOf = useMemo(() => new Map(snap.worktrees.map((w) => [w.path, w.branch])), [snap]);
  const seg = (s: CompareSource, label: string) => (
    <Button size="small" variant={source === s ? "primary" : "default"} onClick={() => setSource(s)}>{label}</Button>
  );

  return (
    <>
      <Box title="Pick a file" icon={<DiffIcon size={16} />}>
        <div className="box-body">
          <div className="cmp-controls">
            <label>Compare against
              <select value={subject} onChange={(e) => { setSubject(e.target.value); setPath(null); }}>
                {snap.worktrees.map((w) => <option key={w.path} value={w.path}>{w.name}{w.isMain ? " (main checkout)" : ""}{w.branch ? ` · ${w.branch}` : ""}</option>)}
              </select>
            </label>
            <span className="cmp-seg">{seg("workingTree", "Working tree")}{seg("committed", "Committed (HEAD)")}</span>
            <span className="muted">Read-only. Same relative path only. Edit in your editor.</span>
          </div>
          <details className="cmp-controls">
            <summary className="muted">Editor command{editor.open ? "" : " (not found: set one)"}</summary>
            <label>Open file <input className="cmp-input" value={openTpl} placeholder={DEFAULT_OPEN} onChange={(e) => saveTpl("wte.editorOpen", setOpenTpl)(e.target.value)} /></label>
            <label>Open diff <input className="cmp-input" value={diffTpl} placeholder={DEFAULT_DIFF} onChange={(e) => saveTpl("wte.editorDiff", setDiffTpl)(e.target.value)} /></label>
            <span className="muted">Run directly, not through a shell. Placeholders: {"{path}"}, {"{a}"}, {"{b}"}. Quote a program path that has spaces.</span>
          </details>
          <input className="cmp-input" placeholder="Filter files, e.g. docs/spec" value={query} onChange={(e) => setQuery(e.target.value)} aria-label="Filter files" />
          <div className="cmp-files" role="listbox" aria-label="Files">
            {files.list.length === 0 && <div className="cmp-file muted">No matching files.</div>}
            {files.list.map((f) => <button key={f} type="button" className={`cmp-file ${f === path ? "on" : ""}`} onClick={() => setPath(f)}>{f}</button>)}
          </div>
          {files.truncated && <div className="reason">Showing the first {files.list.length} matches; type more to narrow the list.</div>}
        </div>
      </Box>

      {error && <div className="flash err">{error}</div>}
      {note && !error && <div className="flash info">{note}</div>}

      {cmp && (
        <Box title={<span className="mono">{cmp.path}</span>} right={<span className="muted">{source === "workingTree" ? "uncommitted edits included" : "as committed at each HEAD"}</span>}>
          <div className="tbl-wrap">
            <table className="tbl">
              <thead><tr><th>Worktree</th><th>Branch</th><th>State</th><th>Size</th><th>Notes</th><th>Actions</th></tr></thead>
              <tbody>
                {cmp.versions.map((v) => {
                  const br = branchOf.get(v.worktree);
                  const notes = [v.tracking === "untracked" || v.tracking === "ignored" ? v.tracking : null, v.blocked ? blockedText[v.blocked] : null, v.reason].filter(Boolean);
                  return (
                    <tr key={v.worktree} className={v.worktree === pick ? "cmp-row-on" : undefined}>
                      <td><div className="cell-name">{v.name}</div><div className="path">{shortPath(v.worktree, home)}</div></td>
                      <td>{br ? <BranchChip name={br} /> : <span className="muted">detached</span>}</td>
                      <td><StatusLabel text={stateText[v.state]} variant={stateVariant[v.state]} /></td>
                      <td className="mono">{size(v.size)}</td>
                      <td>
                        {notes.map((n, i) => <div key={i} className="reason">{n}</div>)}
                        {(() => {
                          const sim = similar[v.worktree];
                          if (!sim || sim === "loading") return null;
                          return (
                            <div className="cmp-sim">
                              {sim.matches.length === 0 && <div className="reason">No similar files found{sim.capped ? " (search was limited)" : ""}.</div>}
                              {sim.matches.map((m) => (
                                <div key={m.path} className="cmp-sim-row">
                                  <span className="mono">{m.path}</span>
                                  <span className="muted"> · {m.exact ? "identical content" : `${m.similarity}% similar`} · possible match, unconfirmed</span>
                                  <Button size="small" onClick={() => openCandidate(m.worktree, m.path)}>Compare</Button>
                                </div>
                              ))}
                              {sim.matches.length > 0 && sim.capped && <div className="reason">More candidates exist; the search or results were limited.</div>}
                            </div>
                          );
                        })()}
                      </td>
                      <td>
                        <div className="cmp-actions">
                          {v.state === "differs" && <Button size="small" onClick={() => { setAdhoc(null); setPick(v.worktree); }}>Show diff</Button>}
                          {v.state === "missing" && source === "workingTree" && similar[v.worktree] === undefined && (
                            <Button size="small" title="Look for files here with similar content. Suggestions are never treated as the same file." onClick={() => findSimilar(v.worktree)}>Find possible matches</Button>
                          )}
                          {similar[v.worktree] === "loading" && <span className="muted">Searching…</span>}
                          {onDisk(v) && (
                            <>
                              <Button size="small" disabled={!editor.open} title={editor.open ? "Open this file in your editor" : "No editor found: set the editor command"}
                                onClick={() => act(api.openInEditor(snap.path, v.worktree, cmp.path, openTpl.trim() || null), "Opened in your editor.")}>Open</Button>
                              {v.state === "differs" && subjectV && (
                                <Button size="small" disabled={!editor.diff} title={editor.diff ? "Open both files in your editor's diff view" : "No editor found: set the editor command"}
                                  onClick={() => act(api.openDiffInEditor(snap.path, subjectV.worktree, v.worktree, cmp.path, diffTpl.trim() || null), "Opened the diff in your editor.")}>Diff in editor</Button>
                              )}
                              <Button size="small" onClick={() => copy(`${v.worktree}/${cmp.path}`)}>Copy path</Button>
                            </>
                          )}
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
          {cmp.skippedWorktrees > 0 && <div className="box-body reason">{cmp.skippedWorktrees} more worktree(s) were not examined (limit 32).</div>}
        </Box>
      )}

      {cmp && other && subjectV && (
        <Box title={adhoc ? `${adhoc.title} (you paired these: not a confirmed match)` : `${subjectV.name} ↔ ${other.name}`} right={
          <label className="muted"><input type="checkbox" checked={ignoreWs} onChange={(e) => setIgnoreWs(e.target.checked)} /> Ignore whitespace and line endings</label>
        }>
          {subjectV.text === null || other.text === null ? (
            <div className="box-body muted">{(subjectV.text === null ? subjectV.blocked : other.blocked) ? blockedText[(subjectV.text === null ? subjectV.blocked : other.blocked)!] : "Content is not available."}</div>
          ) : diff === null ? (
            <div className="box-body muted">Comparing…</div>
          ) : diff.changedLines === 0 && diff.text.length === 0 ? (
            <div className="box-body muted">No differences.</div>
          ) : (
            <>
              <DiffView diff={diff} />
              {diff.truncated && <div className="box-body reason">Diff truncated at 5,000 lines.</div>}
            </>
          )}
        </Box>
      )}
    </>
  );
}
