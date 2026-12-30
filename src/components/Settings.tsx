import { useCallback, useEffect, useRef, useState } from "react";
import { Button, Checkbox, FormControl, TextInput } from "@primer/react";
import type { CliCheck, McpStatus } from "../lib/types";
import { api, isDesktop } from "../lib/api";
import { useScreenData } from "../lib/screenContext";
import { useAgent } from "../lib/agent";
import { AgentSettings } from "./AgentSettings";

// Only a tool picked by hand is remembered; the key differs from the one older versions used, which always held a path.
const CLI_KEY = "wte.mcpCliOverride";

/** Settings: connect the worktree-explorer MCP server to Claude Code. Registering runs `claude mcp add` only when clicked. */
export function Settings({ root, home, repos }: { root: string; home: string; repos: string[] }) {
  const agent = useAgent();
  const [status, setStatus] = useState<McpStatus | null>(null);
  const [check, setCheck] = useState<CliCheck | null>(null);
  const [cliRaw, setCli] = useState(() => localStorage.getItem(CLI_KEY) ?? "");
  const cli = cliRaw.trim(); // empty: use the command-line tool that ships with the app
  const [scanRaw, setScan] = useState(root);
  // home arrives after the first render: default the folder to ~/code once it is known and nothing is set
  useEffect(() => { if (home && home !== "~") setScan((s) => s || `${home}/code`); }, [home]);
  const scan = scanRaw.trim();
  const [writes, setWrites] = useState(false);
  const [preview, setPreview] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  // Codex and Grok answer slowly: only the reply to the latest question is shown
  const asked = useRef(0);
  const repoKey = repos.join("\n"); // the array is new on every render
  const refresh = useCallback(() => {
    const mine = ++asked.current;
    const show = (s: McpStatus | null) => { if (asked.current === mine) setStatus(s); };
    api.mcpStatus(scan, repoKey ? repoKey.split("\n") : []).then(show).catch(() => show(null));
  }, [scan, repoKey]);
  useEffect(() => { asked.current++; setStatus(null); setDone(null); }, [agent.kind]);
  // waits for typing in the folder field to stop, since asking can start a program
  useEffect(() => { const t = setTimeout(refresh, 300); return () => clearTimeout(t); }, [refresh, agent.kind]);
  useEffect(() => { api.mcpCliCheck().then(setCheck).catch((e) => setCheck({ ok: false, path: null, version: null, problem: String(e) })); }, []);
  const cliReady = !!cli || !!check?.ok;

  // the exact command, shown before anything runs
  useEffect(() => {
    setDone(null);
    if (!cliReady || !scan) { setPreview(null); setProblem(null); return; }
    let live = true;
    api.mcpPreview(cli, scan, writes, repos).then((p) => live && (setPreview(p), setProblem(null)), (e) => live && (setPreview(null), setProblem(String(e))));
    return () => { live = false; };
  }, [cli, cliReady, scan, writes, repos, agent.kind]);

  const register = async () => {
    setBusy(true); setDone(null);
    try {
      const ran = await api.mcpRegister(cli, scan, writes, !!status?.registered, repos);
      if (cli) localStorage.setItem(CLI_KEY, cli); else localStorage.removeItem(CLI_KEY);
      setDone(`Registered. Ran: ${ran}`); setProblem(null);
    } catch (e) { setProblem(String(e)); }
    finally { setBusy(false); refresh(); }
  };

  const pick = async (set: (v: string) => void, kind: "file" | "folder") => {
    const p = await (kind === "file" ? api.pickFile() : api.pickFolder());
    if (p) set(p);
  };

  useScreenData("screen", {
    screen: "settings", about: "settings-of-the-Worktree-Explorer-app-not-a-project", chosenAiAgent: agent.kind,
    chosenAiAgentFound: status?.claudeFound ?? null, mcpServerRegisteredWithAgent: status?.registered ?? null, registeredWithWrites: status?.allowWrites ?? null,
    bundledToolWorks: check?.ok ?? null, bundledToolVersion: check?.version ?? null, writesBoxTicked: writes, failed: !!problem,
  });

  return (
    <div style={{ maxWidth: 760 }}>
      <h2 style={{ marginTop: 0 }}>Settings</h2>
      <AgentSettings />

      <h3>MCP server for {agent.title}</h3>
      <p className="muted">Lets {agent.title} read your repositories through <b>worktree-explorer-cli</b>, which <b>Fix with…</b> relies on. Register adds one entry to {agent.title}’s own user settings by running <code>{agent.kind} mcp add</code>. This app changes nothing else.</p>

      {!isDesktop && <div className="flash warn">Registering needs the desktop app (npm run tauri dev).</div>}
      {status && !status.claudeFound && <div className="flash warn">{agent.title} (<code>{agent.kind}</code>) was not found on this computer, so it cannot be registered here.</div>}
      {status?.registered && (
        <div className="flash info">Registered{status.allowWrites ? " with the write tools on" : ", read-only"}. <span className="mono">{status.command} mcp --root {status.root}</span></div>
      )}

      {!cli && check && (check.ok
        ? <div className="flash info">Command-line tool: <b>ships with the app</b>, version {check.version}, runs. <span className="mono">{check.path}</span></div>
        : <div className="flash err">{check.problem}</div>)}
      {!cli && status?.registered && check?.ok && status.command !== check.path && (
        <div className="flash warn">The registered command points somewhere else than this app’s own copy (the app may have moved or been updated). Use Replace registration to point it here.</div>
      )}

      <details className="field" open={!!cli}>
        <summary>Advanced: use a command-line tool of your own</summary>
        <FormControl className="field">
          <FormControl.Label>Path to worktree-explorer-cli</FormControl.Label>
          <div style={{ display: "flex", gap: 8 }}>
            <div style={{ flex: 1 }}><TextInput block value={cliRaw} onChange={(e) => setCli(e.target.value)} placeholder="/absolute/path/to/worktree-explorer-cli" /></div>
            <Button onClick={() => pick(setCli, "file")} disabled={!isDesktop}>Browse…</Button>
          </div>
          <FormControl.Caption>Leave empty to use the one that ships with the app. A tool you pick must sit outside your scanned folders and repositories, and is not run to check it.</FormControl.Caption>
        </FormControl>
      </details>

      <FormControl className="field">
        <FormControl.Label>Folder to scan for repositories</FormControl.Label>
        <div style={{ display: "flex", gap: 8 }}>
          <div style={{ flex: 1 }}><TextInput block value={scanRaw} onChange={(e) => setScan(e.target.value)} placeholder="/absolute/path/to/your/code" /></div>
          <Button onClick={() => pick(setScan, "folder")} disabled={!isDesktop}>Browse…</Button>
        </div>
      </FormControl>

      <FormControl className="field">
        <Checkbox checked={writes} onChange={(e) => setWrites(e.target.checked)} />
        <FormControl.Label>Allow {agent.title} to remove worktrees and branches (<code>--allow-writes</code>)</FormControl.Label>
        <FormControl.Caption>Off by default: the tools can only read. When on, {agent.title} can remove rows you approve; each removal is still re-checked and can be refused.</FormControl.Caption>
      </FormControl>

      {preview && <><div className="muted">This will run:</div><pre className="mono" style={{ whiteSpace: "pre-wrap", margin: "4px 0 12px" }}>{preview}</pre></>}
      {problem && <div className="flash err">{problem}</div>}
      {done && <div className="flash info">{done}</div>}

      <Button variant="primary" onClick={register} disabled={busy || !isDesktop || !status?.claudeFound || !preview}>
        {busy ? "Registering…" : status?.registered ? "Replace registration" : `Register with ${agent.title}`}
      </Button>
    </div>
  );
}
