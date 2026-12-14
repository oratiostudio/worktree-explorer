import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "./api";
import type { Proc, RepoRef, Snapshot } from "./types";

export interface RepoState { loading: boolean; data?: Snapshot; error?: string }

const load = <T,>(k: string, d: T): T => { try { return JSON.parse(localStorage.getItem(k) ?? "") as T; } catch { return d; } };

/** Forward slashes, no trailing slash — so manual entries dedupe against discovered paths. */
export const normPath = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "") || "/";
export const baseName = (p: string) => normPath(p).split("/").pop() || p;
const within = (cwd: string, root: string) => cwd === root || cwd.startsWith(root + "/");

export function useRepos() {
  const [home, setHome] = useState("");
  const [root, setRoot] = useState<string>(() => localStorage.getItem("wte.root") ?? "");
  const [manual, setManual] = useState<string[]>(() => load<string[]>("wte.manual", []).map(normPath));
  const [repos, setRepos] = useState<RepoRef[]>([]);
  const [states, setStates] = useState<Record<string, RepoState>>({});
  const [scanning, setScanning] = useState(false);
  const [scanError, setScanError] = useState<string | null>(null);
  const [activity, setActivity] = useState<Record<string, Proc[]>>({});
  const started = useRef(false);
  const scanId = useRef(0);                       // drops results from superseded scans
  const loadSeq = useRef<Record<string, number>>({}); // drops results from superseded per-repo loads
  const statesRef = useRef(states);
  statesRef.current = states;

  // Which programs are running inside each worktree right now (polled while the window is visible).
  useEffect(() => {
    let live = true;
    let inFlight = false;
    const tick = async () => {
      if (document.hidden || inFlight) return;
      const paths = Object.values(statesRef.current).flatMap((s) => s.data?.worktrees.map((w) => w.path) ?? []);
      if (paths.length === 0) return;
      inFlight = true;
      try {
        const procs = await api.activeProcesses(paths);
        if (!live) return;
        const map: Record<string, Proc[]> = {};
        for (const p of procs) {
          if (p.kind === "other") continue;
          // attribute to the deepest matching worktree path
          const owner = paths.filter((w) => within(normPath(p.cwd), normPath(w))).sort((a, b) => b.length - a.length)[0];
          if (owner) (map[owner] ??= []).push(p);
        }
        setActivity(map);
      } catch { /* detection is best-effort; the backend guard still protects removals */ }
      finally { inFlight = false; }
    };
    tick();
    const id = setInterval(tick, 10000);
    const onVis = () => !document.hidden && tick();
    document.addEventListener("visibilitychange", onVis);
    return () => { live = false; clearInterval(id); document.removeEventListener("visibilitychange", onVis); };
  }, [Object.keys(states).length, scanning]); // eslint-disable-line react-hooks/exhaustive-deps

  const loadOne = useCallback(async (path: string) => {
    const my = (loadSeq.current[path] = (loadSeq.current[path] ?? 0) + 1);
    setStates((s) => ({ ...s, [path]: { ...s[path], loading: true, error: undefined } }));
    try {
      const data = await api.snapshot(path);
      if (loadSeq.current[path] === my) setStates((s) => ({ ...s, [path]: { loading: false, data } }));
    } catch (e) {
      if (loadSeq.current[path] === my) setStates((s) => ({ ...s, [path]: { loading: false, error: String(e) } }));
    }
  }, []);

  const scan = useCallback(async (rootDir: string, manualList: string[]) => {
    const id = ++scanId.current;
    setScanning(true); setScanError(null);
    try {
      const found = rootDir ? await api.discover(rootDir) : [];
      if (id !== scanId.current) return;
      const known = new Set(found.map((r) => normPath(r.path)));
      const extra = manualList.filter((p) => !known.has(p)).map((p) => ({ path: p, name: baseName(p), viaWorktree: false }));
      const all = [...found, ...extra].sort((a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase()));
      setRepos(all);
      // forget repos that are no longer listed so they stop being polled
      setStates((prev) => Object.fromEntries(all.filter((r) => prev[r.path]).map((r) => [r.path, prev[r.path]])));
      // modest concurrency so a big scan doesn't spawn hundreds of git processes at once
      const queue = [...all];
      await Promise.all(Array.from({ length: 3 }, async () => {
        for (let r = queue.shift(); r; r = queue.shift()) {
          if (id !== scanId.current) return;
          await loadOne(r.path);
        }
      }));
    } catch (e) {
      if (id === scanId.current) setScanError(String(e));
    } finally {
      if (id === scanId.current) setScanning(false);
    }
  }, [loadOne]);

  useEffect(() => {
    if (started.current) return;
    started.current = true;
    (async () => {
      const h = normPath(await api.homeDir());
      setHome(h);
      const r = root || (h === "~" ? "~/GitHub" : `${h}/GitHub`);
      setRoot(r);
      await scan(r, manual);
    })();
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  const rescan = () => { localStorage.setItem("wte.root", root); return scan(root, manual); };
  const addRepo = async () => {
    const picked = await api.pickFolder();
    if (!picked) return;
    const path = normPath(picked);
    // A folder git cannot read is not added, so a wrong pick never gets stuck in the list.
    try {
      await api.snapshot(path);
    } catch (e) {
      setScanError(`${path} is not a git repository, so it was not added. ${String(e)}`);
      return;
    }
    setScanError(null);
    const next = [...new Set([...manual, path])];
    setManual(next); localStorage.setItem("wte.manual", JSON.stringify(next));
    await scan(root, next);
  };

  /** Stops listing a repo that was added by hand. The folder itself is never touched. */
  const removeRepo = (path: string) => {
    const p = normPath(path);
    const next = manual.filter((m) => m !== p);
    setManual(next); localStorage.setItem("wte.manual", JSON.stringify(next));
    setRepos((rs) => rs.filter((r) => normPath(r.path) !== p));
    setStates((s) => Object.fromEntries(Object.entries(s).filter(([k]) => normPath(k) !== p)));
  };

  /** Picks the folder to scan with the system folder dialog, then scans it. */
  const chooseRoot = async () => {
    const picked = await api.pickFolder();
    if (!picked) return;
    const r = normPath(picked);
    setRoot(r); localStorage.setItem("wte.root", r);
    await scan(r, manual);
  };

  return { home, root, manual, setRoot, repos, states, activity, scanning, scanError, rescan, addRepo, removeRepo, chooseRoot, refresh: loadOne };
}
