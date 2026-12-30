import { useEffect, useState } from "react";
import { FormControl, Select, TextInput } from "@primer/react";
import { api, isDesktop } from "../lib/api";
import { AGENTS, setAgentKind, setAgentModel, useAgent, type AgentKind } from "../lib/agent";
import type { AgentFound } from "../lib/types";

/** Settings: which AI agent Ask and "Fix with" use, and its model. */
export function AgentSettings() {
  const agent = useAgent();
  const [found, setFound] = useState<AgentFound[] | null>(null);
  useEffect(() => { api.agentsFound().then(setFound).catch(() => setFound([])); }, []);
  const path = found?.find((f) => f.kind === agent.kind)?.path;
  return (
    <>
      <h3>AI agent</h3>
      <p className="muted">Used by the chat panel and the <b>Fix with…</b> buttons, on your own account with that agent.</p>
      <FormControl className="field">
        <FormControl.Label>Agent</FormControl.Label>
        <Select value={agent.kind} onChange={(e) => setAgentKind(e.target.value as AgentKind)}>
          {(Object.keys(AGENTS) as AgentKind[]).map((k) => <Select.Option key={k} value={k}>{AGENTS[k]}</Select.Option>)}
        </Select>
      </FormControl>
      {!isDesktop ? <div className="flash warn">Finding agents needs the desktop app.</div>
        : found && (path ? <div className="flash info">Found at <span className="mono">{path}</span></div> : <div className="flash warn">{agent.title} was not found on this computer.</div>)}
      <FormControl className="field">
        <FormControl.Label>Model</FormControl.Label>
        <TextInput block value={agent.model} onChange={(e) => setAgentModel(e.target.value)} placeholder={`Leave empty for ${agent.title}’s own default`} />
      </FormControl>
    </>
  );
}
