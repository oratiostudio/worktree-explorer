import { useState } from "react";
import { Button } from "@primer/react";
import { HubotIcon } from "@primer/octicons-react";
import type { AgentItem, ClaudeLaunch } from "../lib/types";
import { api, isDesktop } from "../lib/api";
import { useAgent } from "../lib/agent";

/** The one command that connects the MCP server to the agent, as in the README. */
export const mcpSetup = (program: string) => `${program} mcp add worktree-explorer -- /absolute/path/to/worktree-explorer-cli mcp --root ~/code`;

/** Whether `text` reached the clipboard. */
async function copyText(text: string): Promise<boolean> {
  try { await navigator.clipboard.writeText(text); return true; } catch { return false; }
}

/** State for the per-repository "Fix with Claude…" button: `buttons` go in the page title, `panel` below it. */
export function useFixWithClaude(repo: string, name: string) {
  const agent = useAgent();
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<ClaudeLaunch | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [help, setHelp] = useState(false);
  const [copied, setCopied] = useState<string | null>(null);

  const launch = async (items?: AgentItem[], scannedAt?: number) => {
    setBusy(true); setResult(null); setError(null); setCopied(null);
    try { setResult(await api.fixWithClaude(repo, items, scannedAt)); }
    catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  };
  const copy = async (what: string, text: string) => setCopied((await copyText(text)) ? what : "failed");
  const copyNote = (what: string) => copied === what ? <span className="muted"> Copied.</span> : copied === "failed" ? <span className="muted"> Could not copy to the clipboard.</span> : null;

  const helpButton = <Button variant="invisible" onClick={() => setHelp((h) => !h)} aria-expanded={help}>First time?</Button>;

  const buttons = (
    <>
      <Button leadingVisual={HubotIcon} onClick={() => launch()} disabled={busy || !isDesktop} title={`Open ${agent.title} in a terminal in this repository, started on the cleanup prompt`}>{busy ? "Opening…" : `Fix with ${agent.title}…`}</Button>
      {helpButton}
    </>
  );

  const panel = (
    <>
      {error && <div className="flash warn">{error}</div>}
      {result?.launched && (
        <div className="flash info">
          Opened {agent.title} in a terminal for <b>{name}</b>. The prompt asks it to review first and to remove nothing until you approve rows there. If {agent.title} says it has no worktree-explorer tools, see <b>First time?</b>
        </div>
      )}
      {result && !result.launched && (
        <div className="flash warn">
          <div>{agent.title} was not started: {result.reason}. You can paste the prompt into {agent.title} yourself.</div>
          <div style={{ marginTop: 8 }}><Button size="small" onClick={() => copy("prompt", result.prompt)}>Copy prompt</Button>{copyNote("prompt")}</div>
        </div>
      )}
      {help && (
        <div className="flash info">
          <div>The prompt uses the worktree-explorer MCP tools, so {agent.title} needs that server added once. Build or download <span className="mono">worktree-explorer-cli</span>, then run this with your own paths:</div>
          <pre className="mono" style={{ whiteSpace: "pre-wrap", margin: "8px 0" }}>{mcpSetup(agent.kind)}</pre>
          <div><Button size="small" onClick={() => copy("setup", mcpSetup(agent.kind))}>Copy command</Button>{copyNote("setup")}</div>
          <div style={{ marginTop: 8 }}>As set up here the worktree-explorer tools can only read. To let them remove the rows you approve, add <code>--allow-writes</code> after <code>mcp</code>; every removal through them is still re-checked and can be refused. The <b>Settings</b> page can run this command for you.</div>
        </div>
      )}
    </>
  );
  return { buttons, helpButton, panel, launch, busy };
}
