// The AI agent chosen in Settings. Only the kind and a model name are kept; which program that starts is decided by the backend (agent.rs).
import { useSyncExternalStore } from "react";

export type AgentKind = "claude" | "codex" | "grok";
export const AGENTS: Record<AgentKind, string> = { claude: "Claude Code", codex: "Codex", grok: "Grok Build" };
export interface AgentChoice { kind: AgentKind; model: string }

const KEY = "wte.agent";
interface Stored { kind: AgentKind; models: Partial<Record<AgentKind, string>> }

export function parseAgent(text: string | null): Stored {
  try {
    const v = JSON.parse(text ?? "") as Partial<Stored>;
    return { kind: v.kind && Object.hasOwn(AGENTS, v.kind) ? v.kind : "claude", models: v.models ?? {} };
  } catch { return { kind: "claude", models: {} }; }
}

const listeners = new Set<() => void>();
const subscribe = (f: () => void) => { listeners.add(f); return () => { listeners.delete(f); }; };
const read = () => { try { return localStorage.getItem(KEY); } catch { return null; } };

export const agentChoice = (): AgentChoice => {
  const s = parseAgent(read());
  return { kind: s.kind, model: s.models[s.kind] ?? "" };
};

function save(s: Stored) {
  try { localStorage.setItem(KEY, JSON.stringify(s)); } catch { /* private mode */ }
  listeners.forEach((f) => f());
}
export const setAgentKind = (kind: AgentKind) => save({ ...parseAgent(read()), kind });
export const setAgentModel = (model: string) => { const s = parseAgent(read()); save({ ...s, models: { ...s.models, [s.kind]: model } }); };

/** The chosen agent, its name for the screen, and its model. */
export function useAgent() {
  const s = parseAgent(useSyncExternalStore(subscribe, read, () => null));
  return { kind: s.kind, title: AGENTS[s.kind], model: s.models[s.kind] ?? "" };
}
